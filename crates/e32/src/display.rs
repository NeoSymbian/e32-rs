// SPDX-License-Identifier: Apache-2.0
//! The screen. [`Display`]: the boot frame buffer from the HAL, written directly (what the screen driver, scdv, does
//! when there is no window server). [`NeoDisplay`]: the NeoDisplay LDD (docs hardware/display.md DP2, uAPI
//! [`crate::sys::display`]): the screen owner's buffers, presents paced by vsync.

use crate::channel::LogicalChannel;
use crate::chunk::Chunk;
use crate::request::wait_for_request;
use crate::sys::display::{
    self as d, TNeoDisplayBuffer, TNeoDisplayFrame, TNeoDisplayInfo, TNeoDisplayPresent,
    TNeoDisplayRect, control, request,
};
use crate::sys::{self, TRequestStatus, TVersion, ui};

/// The current display mode's frame buffer (32 bits per pixel, `0x00RRGGBB`).
#[derive(Debug)]
pub struct Display {
    pub width: usize,
    pub height: usize,
    /// Bytes between the starts of two lines.
    pub stride: usize,
    base: *mut u8,
}

impl Display {
    /// The current mode from the HAL. `Err(KErrNotSupported)` unless it is 32 bits per pixel.
    pub fn current() -> Result<Self, i32> {
        let i = ui::display_mode_info()?;
        if i.i_bits_per_pixel != 32 || i.i_video_address == 0 {
            return Err(sys::err::KERR_NOT_SUPPORTED);
        }
        Ok(Self {
            width: i.i_size_in_pixels[0] as usize,
            height: i.i_size_in_pixels[1] as usize,
            stride: i.i_offset_between_lines as usize,
            base: (i.i_video_address as usize + i.i_offset_to_first_pixel as usize) as *mut u8,
        })
    }

    /// The pixel at `(x, y)`; `None` outside the screen.
    pub fn pixel(&self, x: usize, y: usize) -> Option<u32> {
        (x < self.width && y < self.height).then(|| {
            // SAFETY: inside the mode's frame buffer, mapped user-readable (as for `blit_to`).
            unsafe {
                self.base
                    .add(y * self.stride + x * 4)
                    .cast::<u32>()
                    .read_volatile()
            }
        })
    }

    /// Copy the rectangle `(x, y, w, h)` of `src` (a `width`-sized frame, `src_stride` pixels per line) to the
    /// same place on the screen; clipped to both.
    pub fn blit(&self, src: &[u32], src_stride: usize, x: usize, y: usize, w: usize, h: usize) {
        self.blit_to(src, src_stride, (x, y, w, h), (x, y));
    }

    /// Copy the rectangle `(sx, sy, w, h)` of `src` (`src_stride` pixels per line) to the screen at `(dx, dy)`;
    /// clipped to the source and the screen.
    pub fn blit_to(
        &self,
        src: &[u32],
        src_stride: usize,
        (sx, sy, w, h): (usize, usize, usize, usize),
        (dx, dy): (usize, usize),
    ) {
        let w = w
            .min(self.width.saturating_sub(dx))
            .min(src_stride.saturating_sub(sx));
        let h = h.min(self.height.saturating_sub(dy));
        for row in 0..h {
            let from = (sy + row) * src_stride + sx;
            let Some(line) = src.get(from..from + w) else {
                return;
            };
            // SAFETY: the row is inside the mode's frame buffer (clipped above); it is mapped user-writable
            // (EMapAttrUserRw, uncached/buffered, so no cache maintenance is needed).
            unsafe {
                let dst = self
                    .base
                    .add((dy + row) * self.stride + dx * 4)
                    .cast::<u32>();
                core::ptr::copy_nonoverlapping(line.as_ptr(), dst, w);
            }
        }
    }
}

/// The NeoDisplay channel: one at a time in the system (a second open: `KErrInUse`), for the screen's owner. While it
/// is open the screen shows its presented buffers; when it closes (or the process dies) the boot frame buffer comes
/// back and the driver frees its buffers once the display stopped reading them.
#[derive(Debug)]
pub struct NeoDisplay {
    ch: LogicalChannel,
}

/// A display buffer mapped in this process (cached): `id` for [`NeoDisplay::present`] and [`NeoDisplay::free`]. The
/// mapping is this process's own chunk handle, so it stays valid after a free; dropping it closes the mapping only.
#[derive(Debug)]
pub struct DisplayBuffer {
    pub id: u32,
    /// Bytes per line.
    pub stride: usize,
    /// Bytes the display reads (`stride * height`).
    pub size: usize,
    chunk: Chunk,
}

impl DisplayBuffer {
    /// The first pixel.
    pub fn base(&self) -> *mut u8 {
        self.chunk.base()
    }

    pub fn chunk(&self) -> &Chunk {
        &self.chunk
    }

    /// The pixels, `0x00RRGGBB` (XRGB8888), `stride / 4` per line. Presenting copies or scans them out; write only the
    /// buffers that are neither on screen nor in flight.
    pub fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: the driver's chunk maps `size` bytes from base, 4-aligned, for as long as our handle is open.
        unsafe { core::slice::from_raw_parts_mut(self.chunk.base().cast::<u32>(), self.size / 4) }
    }
}

impl NeoDisplay {
    /// # Errors
    /// `KErrNotFound` without the driver, `KErrInUse` while another channel is open, `KErrPermissionDenied` without
    /// MultimediaDD, `KErrNotSupported` if it does not take uAPI v1 or the board has no display.
    pub fn open() -> Result<Self, i32> {
        let v = TVersion {
            major: d::VERSION,
            minor: 0,
            build: 0,
        };
        Ok(Self {
            ch: LogicalChannel::open(d::NAME, v)?,
        })
    }

    pub fn channel(&self) -> &LogicalChannel {
        &self.ch
    }

    /// # Safety
    /// `T` must be the struct `op` takes.
    unsafe fn control<T>(&self, op: i32, arg: &mut T) -> Result<i32, i32> {
        // SAFETY: `arg` is a live, exclusive struct for the synchronous call; the caller vouches for its type.
        let r = unsafe {
            self.ch
                .control(op, (arg as *mut T).cast(), core::ptr::null_mut())
        };
        if r < 0 { Err(r) } else { Ok(r) }
    }

    /// GET_INFO: size, stride of an allocated buffer, format, refresh, caps.
    pub fn info(&self) -> Result<TNeoDisplayInfo, i32> {
        let mut i = TNeoDisplayInfo::default();
        // SAFETY: GET_INFO takes a TNeoDisplayInfo.
        unsafe { self.control(control::GET_INFO, &mut i) }?;
        Ok(i)
    }

    /// GET_FRAME: the last frame boundary and the serial on screen (0: none).
    pub fn frame(&self) -> Result<TNeoDisplayFrame, i32> {
        let mut f = TNeoDisplayFrame::default();
        // SAFETY: GET_FRAME takes a TNeoDisplayFrame.
        unsafe { self.control(control::GET_FRAME, &mut f) }?;
        Ok(f)
    }

    /// BUFFER_ALLOC: a zeroed screen-sized XRGB8888 buffer, mapped.
    ///
    /// # Errors
    /// `KErrOverflow` past [`d::MAX_BUFFERS`], `KErrNoMemory`.
    pub fn alloc(&self) -> Result<DisplayBuffer, i32> {
        let mut b = TNeoDisplayBuffer::default();
        // SAFETY: BUFFER_ALLOC takes a TNeoDisplayBuffer.
        unsafe { self.control(control::BUFFER_ALLOC, &mut b) }?;
        Ok(DisplayBuffer {
            id: b.i_id,
            stride: b.i_stride as usize,
            size: b.i_size as usize,
            chunk: Chunk::from_handle(b.i_chunk),
        })
    }

    /// BUFFER_IMPORT: a buffer in someone's shared chunk (e.g. a GPU buffer), `stride` bytes per line from `offset`;
    /// its id.
    ///
    /// # Errors
    /// `KErrNotSupported` if not physically contiguous, `KErrArgument` for a bad stride or offset, `KErrBadHandle`.
    pub fn import(&self, chunk: i32, offset: u32, stride: u32) -> Result<u32, i32> {
        let mut b = TNeoDisplayBuffer {
            i_chunk: chunk,
            i_offset: offset,
            i_stride: stride,
            ..TNeoDisplayBuffer::default()
        };
        // SAFETY: BUFFER_IMPORT takes a TNeoDisplayBuffer.
        unsafe { self.control(control::BUFFER_IMPORT, &mut b) }?;
        Ok(b.i_id)
    }

    /// BUFFER_FREE.
    ///
    /// # Errors
    /// `KErrInUse` while it is on screen or in flight, `KErrArgument` for an unknown id.
    pub fn free(&self, id: u32) -> Result<(), i32> {
        // SAFETY: BUFFER_FREE takes the id by value; nothing is dereferenced.
        let r = unsafe {
            self.ch.control(
                control::BUFFER_FREE,
                id as usize as *mut u8,
                core::ptr::null_mut(),
            )
        };
        if r < 0 { Err(r) } else { Ok(()) }
    }

    /// PRESENT buffer `id` with `damage` (all zero: the whole buffer) from the next frame boundary on; its serial.
    ///
    /// # Errors
    /// `KErrNotReady` while the last present isn't on screen yet, `KErrArgument` for an unknown id.
    pub fn present(&self, id: u32, damage: TNeoDisplayRect) -> Result<u32, i32> {
        let mut p = TNeoDisplayPresent {
            i_buffer: id,
            i_serial: 0,
            i_damage: damage,
        };
        // SAFETY: PRESENT takes a TNeoDisplayPresent.
        unsafe { self.control(control::PRESENT, &mut p) }?;
        Ok(p.i_serial)
    }

    /// NotifyVsync: `status` completes at the next frame boundary, filling `frame`.
    ///
    /// # Safety
    /// `frame` and `status` must stay valid and not move until it completes.
    pub unsafe fn notify_vsync(&self, frame: *mut TNeoDisplayFrame, status: *mut TRequestStatus) {
        // SAFETY: forwarded caller contract.
        unsafe {
            self.ch.request(
                request::NOTIFY_VSYNC,
                status,
                frame.cast(),
                core::ptr::null_mut(),
            )
        };
    }

    /// NotifyPresented: `status` completes at the first frame boundary with present `serial` (or a later one) on
    /// screen, at once if it already is; fills `frame`.
    ///
    /// # Safety
    /// `frame` and `status` must stay valid and not move until it completes.
    pub unsafe fn notify_presented(
        &self,
        serial: u32,
        frame: *mut TNeoDisplayFrame,
        status: *mut TRequestStatus,
    ) {
        // SAFETY: forwarded caller contract; the kernel reads i_serial during the call.
        unsafe {
            frame.write(TNeoDisplayFrame {
                i_serial: serial,
                ..TNeoDisplayFrame::default()
            });
            self.ch.request(
                request::NOTIFY_PRESENTED,
                status,
                frame.cast(),
                core::ptr::null_mut(),
            )
        };
    }

    /// DoCancel: [`d::CANCEL_VSYNC`] | [`d::CANCEL_PRESENTED`].
    pub fn cancel(&self, mask: u32) {
        self.ch.cancel(mask);
    }

    /// Block until the next frame boundary.
    pub fn wait_vsync(&self) -> Result<TNeoDisplayFrame, i32> {
        let mut f = TNeoDisplayFrame::default();
        let mut st = TRequestStatus::pending();
        // SAFETY: `f` and `st` outlive the request: we wait for it.
        unsafe { self.notify_vsync(&mut f, &mut st) };
        let r = wait_for_request(&st);
        if r < 0 { Err(r) } else { Ok(f) }
    }

    /// Block until present `serial` is on screen.
    pub fn wait_presented(&self, serial: u32) -> Result<TNeoDisplayFrame, i32> {
        let mut f = TNeoDisplayFrame::default();
        let mut st = TRequestStatus::pending();
        // SAFETY: `f` and `st` outlive the request: we wait for it.
        unsafe { self.notify_presented(serial, &mut f, &mut st) };
        let r = wait_for_request(&st);
        if r < 0 { Err(r) } else { Ok(f) }
    }
}
