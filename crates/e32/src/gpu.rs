// SPDX-License-Identifier: Apache-2.0
//! NeoGpu, the Adreno's kernel driver (docs hardware/gpu.md): a [`LogicalChannel`] on "NeoGpu" with the v1 uAPI of
//! [`crate::sys::gpu`]. W1 has GET_PARAM and LOAD_FIRMWARE; the rest answers `KErrNotSupported` for now.

use crate::channel::LogicalChannel;
use crate::sys::TVersion;
use crate::sys::gpu::{self, TNeoGpuFirmware, TNeoGpuParam, control};

/// `MSM_PIPE_3D0`, the pipe Mesa's freedreno asks every GET_PARAM on.
const PIPE_3D0: u32 = 0x10;

/// One channel per process; the kernel cleans up when the process dies.
#[derive(Debug)]
pub struct Gpu {
    ch: LogicalChannel,
}

impl Gpu {
    /// # Errors
    /// `KErrNotFound` without the driver; `KErrNotSupported` if it does not take uAPI v1.
    pub fn open() -> Result<Self, i32> {
        let v = TVersion {
            major: gpu::VERSION,
            minor: 0,
            build: 0,
        };
        Ok(Self {
            ch: LogicalChannel::open(gpu::NAME, v)?,
        })
    }

    pub fn channel(&self) -> &LogicalChannel {
        &self.ch
    }

    /// A [`control`] op on its struct: the driver's answer, or its negative error.
    ///
    /// # Safety
    /// `T` must be the struct `op` takes (or one whose pointers are valid for the op).
    pub unsafe fn control<T>(&self, op: i32, arg: &mut T) -> Result<i32, i32> {
        // SAFETY: `arg` is a live, exclusive struct for the synchronous call; the caller vouches for its type.
        let r = unsafe {
            self.ch
                .control(op, (arg as *mut T).cast(), core::ptr::null_mut())
        };
        if r < 0 { Err(r) } else { Ok(r) }
    }

    /// GET_PARAM: one of [`gpu::param`].
    ///
    /// # Errors
    /// The driver's, e.g. `KErrNotSupported` for an id it does not know.
    pub fn param(&self, id: u32) -> Result<u64, i32> {
        let mut p = TNeoGpuParam {
            i_pipe: PIPE_3D0,
            i_param: id,
            ..TNeoGpuParam::default()
        };
        // SAFETY: GET_PARAM takes a TNeoGpuParam.
        unsafe { self.control(control::GET_PARAM, &mut p) }?;
        Ok(p.i_value)
    }

    /// LOAD_FIRMWARE: `bytes` at `offset` of image `kind` ([`gpu::fw`]; `segment` = the zap's program header index),
    /// whose whole size is `total`, in pieces of at most [`gpu::FW_PIECE`] bytes.
    ///
    /// # Errors
    /// The driver's (`KErrPermissionDenied` without CommDD); `KErrArgument` if an offset passes 4 GB.
    pub fn load_firmware(
        &self,
        kind: u32,
        segment: u32,
        total: u32,
        offset: u32,
        bytes: &[u8],
    ) -> Result<(), i32> {
        let mut at = offset;
        for piece in bytes.chunks(gpu::FW_PIECE) {
            let mut f = TNeoGpuFirmware {
                i_kind: kind,
                i_segment: segment,
                i_offset: at,
                i_len: piece.len() as u32,
                i_data: piece.as_ptr() as u64,
                i_total: total,
                i_pad: 0,
            };
            // SAFETY: LOAD_FIRMWARE takes a TNeoGpuFirmware; it reads i_len bytes at i_data, a live slice, during the call.
            unsafe { self.control(control::LOAD_FIRMWARE, &mut f) }?;
            at = at
                .checked_add(piece.len() as u32)
                .ok_or(crate::sys::err::KERR_ARGUMENT)?;
        }
        Ok(())
    }

    /// LOAD_FIRMWARE [`gpu::fw::START`]: boot the GPU with the images loaded.
    ///
    /// # Errors
    /// The driver's: a missing image, or the GMU / CP bring-up's failure.
    pub fn start(&self) -> Result<(), i32> {
        let mut f = TNeoGpuFirmware {
            i_kind: gpu::fw::START,
            ..TNeoGpuFirmware::default()
        };
        // SAFETY: LOAD_FIRMWARE takes a TNeoGpuFirmware; START has no data.
        unsafe { self.control(control::LOAD_FIRMWARE, &mut f) }.map(drop)
    }
}
