// SPDX-License-Identifier: Apache-2.0
//! The NeoDisplay LDD's user interface, v1: a mirror of the kernel's `baseport/arm64/common/inc/neo_display.h` (docs
//! hardware/display.md DP2). Change both together and bump [`VERSION`].
//!
//! One channel at a time, for the process that owns the screen (a second open: `KErrInUse`); opening needs
//! `ECapabilityMultimediaDD`. Buffers are physically contiguous shared chunks mapped cached; `PRESENT` cleans the
//! damage and arms a flip for the next frame boundary. One present is in flight at a time (a second: `KErrNotReady`).
//! When the channel closes the screen goes back to the boot framebuffer. The `const` asserts below pin the layouts.

/// `KNeoDisplayVersion`: `TVersion(1, 0, 0)` at channel create.
pub const VERSION: u8 = 1;
/// `KNeoDisplayName`: the logical device.
pub const NAME: &str = "NeoDisplay";

/// `TNeoDisplayControl`: `DoControl(function, a1, a2)`, a1 points at the op's struct unless noted.
pub mod control {
    /// [`super::TNeoDisplayInfo`] (out)
    pub const GET_INFO: i32 = 1;
    /// [`super::TNeoDisplayBuffer`]: in `i_format` (0 = the display's), out the rest
    pub const BUFFER_ALLOC: i32 = 2;
    /// [`super::TNeoDisplayBuffer`]: in `i_chunk`, `i_offset`, `i_stride`, `i_format`; out `i_id`, `i_size`. The chunk
    /// must be physically contiguous over the buffer (else `KErrNotSupported`)
    pub const BUFFER_IMPORT: i32 = 3;
    /// a1 = buffer id (by value); `KErrInUse` while shown or pending
    pub const BUFFER_FREE: i32 = 4;
    /// [`super::TNeoDisplayPresent`]: in `i_buffer`, `i_damage`; out `i_serial`. `KErrNotReady`: the last present
    /// isn't on screen yet
    pub const PRESENT: i32 = 5;
    /// [`super::TNeoDisplayFrame`] (out): the last frame boundary, the serial shown
    pub const GET_FRAME: i32 = 6;
}

/// `TNeoDisplayRequest`: `DoRequest(function, status, a1)`, a1 = `*mut TNeoDisplayFrame` (filled at completion). One
/// of each outstanding (a second: `KErrInUse`); `KErrCancel` on DoCancel or channel close.
pub mod request {
    /// the next frame boundary
    pub const NOTIFY_VSYNC: i32 = 1;
    /// a1->i_serial (in): the first frame boundary at which that present (or a later one) is on screen; at once if it
    /// already is
    pub const NOTIFY_PRESENTED: i32 = 2;
}
/// `KNeoDisplayCancelVsync`, `KNeoDisplayCancelPresented`: DoCancel mask bits.
pub const CANCEL_VSYNC: u32 = 1;
pub const CANCEL_PRESENTED: u32 = 2;

/// `KNeoDisplayMaxBuffers`: allocated + imported, per channel.
pub const MAX_BUFFERS: u32 = 3;
/// `KNeoDisplayFormatXrgb8888`: DRM fourcc 'XR24', 32 bpp, B G R x in memory; v1's only format.
pub const FORMAT_XRGB8888: u32 = 0x3432_5258;

/// `TNeoDisplayInfo::i_caps`: frame boundaries come from the display (else a timer: QEMU virt).
pub const CAP_VSYNC_IRQ: u32 = 0x1;
/// Present scans the buffer out (else the driver copies its damage).
pub const CAP_SCANOUT: u32 = 0x2;
/// [`control::BUFFER_IMPORT`] works.
pub const CAP_IMPORT: u32 = 0x4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TNeoDisplayInfo {
    pub i_width: u32,
    pub i_height: u32,
    /// bytes per line of an allocated buffer
    pub i_stride: u32,
    pub i_format: u32,
    /// 60000
    pub i_refresh_milli_hz: u32,
    /// 1 in v1
    pub i_planes: u32,
    pub i_caps: u32,
    pub i_max_buffers: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoDisplayBuffer {
    /// 0 .. i_max_buffers - 1
    pub i_id: u32,
    /// a chunk handle in the caller's process (alloc: out, import: in)
    pub i_chunk: i32,
    /// the first pixel's offset in the chunk (alloc: 0)
    pub i_offset: u32,
    /// bytes per line, >= width * 4, a multiple of 4
    pub i_stride: u32,
    /// bytes the display reads: i_stride * height
    pub i_size: u32,
    pub i_format: u32,
    /// 0 in v1
    pub i_flags: u32,
    pub i_pad: u32,
}

/// `i_width` or `i_height` 0: the whole buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TNeoDisplayRect {
    pub i_x: i32,
    pub i_y: i32,
    pub i_width: i32,
    pub i_height: i32,
}

/// `i_damage`: every pixel the CPU wrote into this buffer since it was last presented, and what differs from the
/// frame on screen.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoDisplayPresent {
    pub i_buffer: u32,
    /// out: 1, 2, 3, ... per channel
    pub i_serial: u32,
    pub i_damage: TNeoDisplayRect,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TNeoDisplayFrame {
    /// a running count of frame boundaries (it rises only while vsync runs)
    pub i_frame: u64,
    /// when: the generic timer (User::FastCounter's clock) in ns
    pub i_time_ns: u64,
    /// in: NOTIFY_PRESENTED's serial; out: the serial on screen (0: none)
    pub i_serial: u32,
    pub i_pad: u32,
}

const _: () = assert!(core::mem::size_of::<TNeoDisplayInfo>() == 32);
const _: () = assert!(core::mem::size_of::<TNeoDisplayBuffer>() == 32);
const _: () = assert!(core::mem::offset_of!(TNeoDisplayBuffer, i_size) == 16);
const _: () = assert!(core::mem::size_of::<TNeoDisplayRect>() == 16);
const _: () = assert!(core::mem::size_of::<TNeoDisplayPresent>() == 24);
const _: () = assert!(core::mem::offset_of!(TNeoDisplayPresent, i_damage) == 8);
const _: () = assert!(
    core::mem::size_of::<TNeoDisplayFrame>() == 24
        && core::mem::align_of::<TNeoDisplayFrame>() == 8
);
const _: () = assert!(core::mem::offset_of!(TNeoDisplayFrame, i_serial) == 16);
