// SPDX-License-Identifier: Apache-2.0
//! `RBusLogicalChannel`: a channel on a kernel device driver (an LDD), by name and version. The encodings are euser's
//! (`us_ksvr.cpp` DoCreate, `us_exec.cpp` DoControl / DoRequest / DoCancel).

use crate::sys::{self, TChannelCreateInfo8, TOwnerType, TPtrC8, TRequestStatus, TVersion, err};

/// `KMaxKernelName`: the longest device name `ChannelCreate` takes.
const MAX_NAME: usize = 0x80;

/// A process-owned channel handle, closed on drop.
#[derive(Debug)]
pub struct LogicalChannel {
    handle: i32,
}

impl LogicalChannel {
    /// Open a channel on the logical device `name` (no unit, no physical device, no info), like
    /// `RBusLogicalChannel::DoCreate(name, version, KNullUnit, NULL, NULL, EOwnerProcess)`.
    ///
    /// # Errors
    /// `KErrBadName` for an empty or too long name; otherwise what the kernel or the driver's `DoCreate` answers
    /// (`KErrNotFound` without the device, `KErrNotSupported` for a version it does not take).
    pub fn open(name: &str, version: TVersion) -> Result<Self, i32> {
        if name.is_empty() || name.len() > MAX_NAME {
            return Err(err::KERR_BAD_NAME);
        }
        let name = TPtrC8::new(name.as_bytes());
        let info = TChannelCreateInfo8 {
            i_version: version.packed(),
            i_unit: sys::KNULL_UNIT,
            i_physical_device: core::ptr::null(),
            i_info: core::ptr::null(),
        };
        // SAFETY: `name` describes live bytes; `info` has no descriptors.
        let h = unsafe { sys::channel_create(&name, &info, TOwnerType::Process) };
        if h < 0 {
            Err(h)
        } else {
            Ok(Self { handle: h })
        }
    }

    pub fn handle(&self) -> i32 {
        self.handle
    }

    /// `DoControl(function, a1, a2)`: the driver's synchronous answer (a negative error, or its value).
    ///
    /// # Safety
    /// `a1` and `a2` must be what the driver's `function` expects (e.g. a pointer to a live struct of its type, valid
    /// and not otherwise accessed during the call).
    pub unsafe fn control(&self, function: i32, a1: *mut u8, a2: *mut u8) -> i32 {
        // SAFETY: forwarded caller contract.
        unsafe { sys::channel_request(self.handle, function, a1 as u32, a2 as u32) }
    }

    /// `DoRequest(req, status, a1, a2)`: set `status` pending and queue the asynchronous request; the driver completes
    /// it (or [`cancel`](Self::cancel) does with `KErrCancel`).
    ///
    /// # Safety
    /// `status`, and whatever `a1`/`a2` point at, must stay valid and not move until the request completes (wait for
    /// it, after a cancel too); `a1`/`a2` must be what the driver's `req` expects.
    pub unsafe fn request(&self, req: i32, status: *mut TRequestStatus, a1: *mut u8, a2: *mut u8) {
        let args = [a1 as u32, a2 as u32];
        // SAFETY: the caller vouches for `status`; the kernel reads `args` during the call only (kumemget).
        unsafe {
            status.write(TRequestStatus::pending());
            sys::channel_request(self.handle, !req, status as u32, args.as_ptr() as u32);
        }
    }

    /// `DoCancel(mask)`: the requests the driver maps `mask`'s bits to complete with `KErrCancel`.
    pub fn cancel(&self, mask: u32) {
        // SAFETY: DoCancel takes only numbers.
        unsafe { sys::channel_request(self.handle, sys::KMAX_TINT, mask, 0) };
    }
}

impl Drop for LogicalChannel {
    fn drop(&mut self) {
        sys::handle_close(self.handle);
    }
}
