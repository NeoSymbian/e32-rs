// SPDX-License-Identifier: Apache-2.0
//! NeoGpu, the Adreno's kernel driver (docs hardware/gpu.md): a [`LogicalChannel`] on "NeoGpu" with the v1 uAPI of
//! [`crate::sys::gpu`]: buffers ([`Gpu::gem_new`], mapped with [`Gpu::map`]), submit queues and fences, sync objects
//! (binary and timeline), and LOAD_FIRMWARE for GPUINIT.EXE. Handles are the driver's `u32`s; timeouts are relative ns
//! (0 = poll), expiry is `KErrTimedOut`. On QEMU `virt` the kernel's stub retires every submit at once.

use crate::channel::LogicalChannel;
use crate::chunk::Chunk;
use crate::sys::gpu::{
    self, TNeoGpuFirmware, TNeoGpuGemInfo, TNeoGpuGemNew, TNeoGpuParam, TNeoGpuShare,
    TNeoGpuSubmit, TNeoGpuSubmitBo, TNeoGpuSubmitCmd, TNeoGpuSyncobj, TNeoGpuSyncobjArray,
    TNeoGpuSyncobjRef, TNeoGpuSyncobjWait, TNeoGpuWait, control, request,
};
use crate::sys::{TRequestStatus, TVersion};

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

    /// An op whose a1 is a number (a handle or a queue id), not a struct.
    fn control_value(&self, op: i32, value: u32) -> Result<(), i32> {
        // SAFETY: the op takes a1 by value; nothing is dereferenced.
        let r = unsafe {
            self.ch
                .control(op, value as usize as *mut u8, core::ptr::null_mut())
        };
        if r < 0 { Err(r) } else { Ok(()) }
    }

    /// GEM_NEW: a buffer of `size` bytes (rounded up to 4 KB), `flags` = [`gpu::BO_WC`] or [`gpu::BO_CACHED`] (then
    /// [`cpu_prep`](Self::cpu_prep) before the CPU reads what the GPU wrote); its handle.
    ///
    /// # Errors
    /// `KErrNotSupported` for [`gpu::BO_CACHED_COHERENT`], `KErrArgument` for bad flags or size, `KErrNoMemory`.
    pub fn gem_new(&self, size: u64, flags: u32) -> Result<u32, i32> {
        let mut n = TNeoGpuGemNew {
            i_size: size,
            i_flags: flags,
            i_handle: 0,
        };
        // SAFETY: GEM_NEW takes a TNeoGpuGemNew.
        unsafe { self.control(control::GEM_NEW, &mut n) }?;
        Ok(n.i_handle)
    }

    /// GEM_INFO `what` ([`gpu::info`]): its value (GET_OFFSET: a new chunk handle, see [`Gpu::map`]).
    ///
    /// # Errors
    /// `KErrBadHandle` for an unknown buffer.
    pub fn gem_info(&self, handle: u32, what: u32) -> Result<u64, i32> {
        let mut i = TNeoGpuGemInfo {
            i_handle: handle,
            i_info: what,
            ..TNeoGpuGemInfo::default()
        };
        // SAFETY: GEM_INFO takes a TNeoGpuGemInfo.
        unsafe { self.control(control::GEM_INFO, &mut i) }?;
        Ok(i.i_value)
    }

    /// The buffer's GPU address in this channel.
    ///
    /// # Errors
    /// `KErrBadHandle`.
    pub fn iova(&self, handle: u32) -> Result<u64, i32> {
        self.gem_info(handle, gpu::info::GET_IOVA)
    }

    /// The buffer mapped in this process (write-combined, or cached for [`gpu::BO_CACHED`]): a chunk of its own,
    /// closed on drop.
    ///
    /// # Errors
    /// `KErrBadHandle`.
    pub fn map(&self, handle: u32) -> Result<Chunk, i32> {
        Ok(Chunk::from_handle(
            self.gem_info(handle, gpu::info::GET_OFFSET)? as i32,
        ))
    }

    /// GEM_CLOSE. A submit still using the buffer keeps it until it retires.
    ///
    /// # Errors
    /// `KErrBadHandle`.
    pub fn gem_close(&self, handle: u32) -> Result<(), i32> {
        self.control_value(control::GEM_CLOSE, handle)
    }

    /// GEM_CPU_PREP: wait until the GPU is done with the buffer ([`gpu::PREP_READ`]: its writers;
    /// [`gpu::PREP_WRITE`]: everyone; with [`gpu::PREP_NO_SYNC`], `KErrInUse` instead of waiting); then, for a
    /// [`gpu::BO_CACHED`] buffer, drop the CPU's cached lines of it so it reads the GPU's writes.
    ///
    /// # Errors
    /// `KErrTimedOut`, `KErrInUse`, `KErrBadHandle`.
    pub fn cpu_prep(&self, handle: u32, op: u32, timeout_ns: i64) -> Result<(), i32> {
        let mut p = gpu::TNeoGpuCpuPrep {
            i_handle: handle,
            i_op: op,
            i_timeout_ns: timeout_ns,
        };
        // SAFETY: GEM_CPU_PREP takes a TNeoGpuCpuPrep.
        unsafe { self.control(control::GEM_CPU_PREP, &mut p) }.map(drop)
    }

    /// GEM_CPU_FINI.
    ///
    /// # Errors
    /// `KErrBadHandle`.
    pub fn cpu_fini(&self, handle: u32) -> Result<(), i32> {
        self.control_value(control::GEM_CPU_FINI, handle)
    }

    /// Export a buffer: a chunk handle another process can [`import`](Self::import) (pass it like any handle).
    ///
    /// # Errors
    /// `KErrBadHandle`.
    pub fn export(&self, handle: u32) -> Result<Chunk, i32> {
        let mut s = TNeoGpuShare {
            i_handle: handle,
            i_chunk: 0,
        };
        // SAFETY: GEM_EXPORT takes a TNeoGpuShare.
        unsafe { self.control(control::GEM_EXPORT, &mut s) }?;
        Ok(Chunk::from_handle(s.i_chunk))
    }

    /// Import an exported buffer by its chunk handle; one this channel has already gives its existing handle.
    ///
    /// # Errors
    /// `KErrBadHandle` (not a chunk), `KErrArgument` (not a NeoGpu buffer).
    pub fn import(&self, chunk: i32) -> Result<u32, i32> {
        let mut s = TNeoGpuShare {
            i_handle: 0,
            i_chunk: chunk,
        };
        // SAFETY: GEM_IMPORT takes a TNeoGpuShare.
        unsafe { self.control(control::GEM_IMPORT, &mut s) }?;
        Ok(s.i_handle)
    }

    /// SUBMITQUEUE_NEW: a queue id (queue 0 always exists).
    ///
    /// # Errors
    /// `KErrArgument` for a priority past [`gpu::param::PRIORITIES`].
    pub fn queue_new(&self, prio: u32, flags: u32) -> Result<u32, i32> {
        let mut q = gpu::TNeoGpuQueue {
            i_flags: flags,
            i_prio: prio,
            ..gpu::TNeoGpuQueue::default()
        };
        // SAFETY: SUBMITQUEUE_NEW takes a TNeoGpuQueue.
        unsafe { self.control(control::QUEUE_NEW, &mut q) }?;
        Ok(q.i_id)
    }

    /// SUBMITQUEUE_CLOSE.
    ///
    /// # Errors
    /// `KErrNotFound`.
    pub fn queue_close(&self, id: u32) -> Result<(), i32> {
        self.control_value(control::QUEUE_CLOSE, id)
    }

    /// GEM_SUBMIT on `queue`: `cmds` index into `bos`; `wait`/`signal` are sync objects it waits for before it runs
    /// and signals when it retires. Its fence (a seqno on the queue).
    ///
    /// # Errors
    /// `KErrBadHandle`, `KErrArgument` (a range or flag), `KErrNotFound` (queue), `KErrNotSupported` without a GPU.
    pub fn submit(
        &self,
        queue: u32,
        bos: &[TNeoGpuSubmitBo],
        cmds: &[TNeoGpuSubmitCmd],
        wait: &[TNeoGpuSyncobjRef],
        signal: &[TNeoGpuSyncobjRef],
    ) -> Result<u32, i32> {
        let mut flags = 0;
        if !wait.is_empty() {
            flags |= gpu::SUBMIT_SYNCOBJ_IN;
        }
        if !signal.is_empty() {
            flags |= gpu::SUBMIT_SYNCOBJ_OUT;
        }
        let mut s = TNeoGpuSubmit {
            i_flags: flags,
            i_nr_bos: bos.len() as u32,
            i_nr_cmds: cmds.len() as u32,
            i_bos: bos.as_ptr() as u64,
            i_cmds: cmds.as_ptr() as u64,
            i_fence_fd: -1,
            i_queue_id: queue,
            i_in_syncobjs: wait.as_ptr() as u64,
            i_out_syncobjs: signal.as_ptr() as u64,
            i_nr_in_syncobjs: wait.len() as u32,
            i_nr_out_syncobjs: signal.len() as u32,
            i_syncobj_stride: core::mem::size_of::<TNeoGpuSyncobjRef>() as u32,
            ..TNeoGpuSubmit::default()
        };
        // SAFETY: SUBMIT takes a TNeoGpuSubmit; the kernel reads the slices it points at during the call.
        unsafe { self.control(control::SUBMIT, &mut s) }?;
        Ok(s.i_fence)
    }

    /// WAIT_FENCE: block until `fence` on `queue` retired.
    ///
    /// # Errors
    /// `KErrTimedOut`, `KErrAbort` (it faulted), `KErrArgument` (never submitted), `KErrNotFound` (queue).
    pub fn wait_fence(&self, queue: u32, fence: u32, timeout_ns: i64) -> Result<(), i32> {
        let mut w = TNeoGpuWait {
            i_fence: fence,
            i_timeout_ns: timeout_ns,
            i_queue_id: queue,
            ..TNeoGpuWait::default()
        };
        // SAFETY: WAIT_FENCE takes a TNeoGpuWait.
        unsafe { self.control(control::WAIT_FENCE, &mut w) }.map(drop)
    }

    /// NotifyFence: `status` completes when `wait`'s fence retires (or its timeout passes, or [`gpu::CANCEL_FENCE`]).
    ///
    /// # Safety
    /// `wait` and `status` must stay valid and not move until it completes.
    pub unsafe fn notify_fence(&self, wait: *mut TNeoGpuWait, status: *mut TRequestStatus) {
        // SAFETY: forwarded caller contract.
        unsafe {
            self.ch.request(
                request::NOTIFY_FENCE,
                status,
                wait.cast(),
                core::ptr::null_mut(),
            )
        };
    }

    /// NotifySyncobj: as [`Gpu::syncobj_wait`], completing `status`; the kernel writes `i_first_signaled` back.
    ///
    /// # Safety
    /// `wait`, the arrays it points at, and `status` must stay valid and not move until it completes.
    pub unsafe fn notify_syncobj(
        &self,
        wait: *mut TNeoGpuSyncobjWait,
        status: *mut TRequestStatus,
    ) {
        // SAFETY: forwarded caller contract.
        unsafe {
            self.ch.request(
                request::NOTIFY_SYNCOBJ,
                status,
                wait.cast(),
                core::ptr::null_mut(),
            )
        };
    }

    /// DoCancel: [`gpu::CANCEL_FENCE`] | [`gpu::CANCEL_SYNCOBJ`].
    pub fn cancel(&self, mask: u32) {
        self.ch.cancel(mask);
    }

    /// SYNCOBJ_CREATE, signaled or not.
    ///
    /// # Errors
    /// `KErrNoMemory`.
    pub fn syncobj_create(&self, signaled: bool) -> Result<u32, i32> {
        let mut o = TNeoGpuSyncobj {
            i_handle: 0,
            i_flags: signaled as u32,
        };
        // SAFETY: SYNCOBJ_CREATE takes a TNeoGpuSyncobj.
        unsafe { self.control(control::SYNCOBJ_CREATE, &mut o) }?;
        Ok(o.i_handle)
    }

    /// SYNCOBJ_DESTROY.
    ///
    /// # Errors
    /// `KErrBadHandle`.
    pub fn syncobj_destroy(&self, handle: u32) -> Result<(), i32> {
        self.control_value(control::SYNCOBJ_DESTROY, handle)
    }

    fn syncobj_array(
        &self,
        op: i32,
        handles: &[u32],
        points: Option<&mut [u64]>,
        flags: u32,
    ) -> Result<(), i32> {
        if points.as_ref().is_some_and(|p| p.len() != handles.len()) {
            return Err(crate::sys::err::KERR_ARGUMENT);
        }
        let mut a = TNeoGpuSyncobjArray {
            i_handles: handles.as_ptr() as u64,
            i_points: points.map_or(0, |p| p.as_mut_ptr() as u64),
            i_count: handles.len() as u32,
            i_flags: flags,
        };
        // SAFETY: the op takes a TNeoGpuSyncobjArray; the kernel reads (or, QUERY, writes) the slices during the call.
        unsafe { self.control(op, &mut a) }.map(drop)
    }

    /// SYNCOBJ_RESET: no fence any more.
    ///
    /// # Errors
    /// `KErrBadHandle`.
    pub fn syncobj_reset(&self, handles: &[u32]) -> Result<(), i32> {
        self.syncobj_array(control::SYNCOBJ_RESET, handles, None, 0)
    }

    /// SYNCOBJ_SIGNAL (binary) or TIMELINE_SIGNAL (`points`: each must pass the timeline's last).
    ///
    /// # Errors
    /// `KErrBadHandle`, `KErrArgument`.
    pub fn syncobj_signal(&self, handles: &[u32], points: Option<&mut [u64]>) -> Result<(), i32> {
        self.syncobj_array(control::SYNCOBJ_SIGNAL, handles, points, 0)
    }

    /// SYNCOBJ_QUERY: each timeline's signaled point into `points` ([`gpu::SYNCOBJ_QUERY_LAST_SUBMITTED`]: its last).
    ///
    /// # Errors
    /// `KErrBadHandle`.
    pub fn syncobj_query(
        &self,
        handles: &[u32],
        points: &mut [u64],
        flags: u32,
    ) -> Result<(), i32> {
        self.syncobj_array(control::SYNCOBJ_QUERY, handles, Some(points), flags)
    }

    /// SYNCOBJ_WAIT (or TIMELINE_WAIT with `points`): all or any ([`gpu::WAIT_ALL`], [`gpu::WAIT_FOR_SUBMIT`],
    /// [`gpu::WAIT_AVAILABLE`]); the first index signaled.
    ///
    /// # Errors
    /// `KErrTimedOut`; `KErrArgument` for nothing submitted (without WAIT_FOR_SUBMIT); `KErrBadHandle`.
    pub fn syncobj_wait(
        &self,
        handles: &[u32],
        points: Option<&[u64]>,
        timeout_ns: i64,
        flags: u32,
    ) -> Result<u32, i32> {
        if points.is_some_and(|p| p.len() != handles.len()) {
            return Err(crate::sys::err::KERR_ARGUMENT);
        }
        let mut w = TNeoGpuSyncobjWait {
            i_handles: handles.as_ptr() as u64,
            i_points: points.map_or(0, |p| p.as_ptr() as u64),
            i_timeout_ns: timeout_ns,
            i_count: handles.len() as u32,
            i_flags: flags,
            ..TNeoGpuSyncobjWait::default()
        };
        // SAFETY: SYNCOBJ_WAIT takes a TNeoGpuSyncobjWait; the kernel reads the slices during the call.
        unsafe { self.control(control::SYNCOBJ_WAIT, &mut w) }?;
        Ok(w.i_first_signaled)
    }

    /// SYNCOBJ_EXPORT: the sync object's current fence as a handle (a kernel object) another process can import.
    ///
    /// # Errors
    /// `KErrBadHandle`; `KErrArgument` if it has no fence.
    pub fn syncobj_export(&self, handle: u32) -> Result<i32, i32> {
        let mut s = TNeoGpuShare {
            i_handle: handle,
            i_chunk: 0,
        };
        // SAFETY: SYNCOBJ_EXPORT takes a TNeoGpuShare.
        unsafe { self.control(control::SYNCOBJ_EXPORT, &mut s) }?;
        Ok(s.i_chunk)
    }

    /// SYNCOBJ_IMPORT: a new sync object holding an exported fence.
    ///
    /// # Errors
    /// `KErrBadHandle` for anything but an exported fence.
    pub fn syncobj_import(&self, fence: i32) -> Result<u32, i32> {
        let mut s = TNeoGpuShare {
            i_handle: 0,
            i_chunk: fence,
        };
        // SAFETY: SYNCOBJ_IMPORT takes a TNeoGpuShare.
        unsafe { self.control(control::SYNCOBJ_IMPORT, &mut s) }?;
        Ok(s.i_handle)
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
