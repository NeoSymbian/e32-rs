// SPDX-License-Identifier: Apache-2.0
//! The NeoGpu LDD's user interface, v1: a mirror of the kernel's `baseport/arm64/common/inc/neo_gpu.h` (docs
//! hardware/gpu.md "The uAPI, v1"). Change both together and bump [`VERSION`].
//!
//! The kernel (ILP32 AArch64) and the user side (AArch32) both have 32-bit pointers, and every struct has
//! fixed-width fields with 8-byte alignment, so one layout serves both; pointers in a struct are user addresses widened
//! to `u64`. The `const` asserts below pin each size and the offsets after the first `u64` of each struct.

/// `KNeoGpuVersion`: `TVersion(1, 0, 0)` at channel create.
pub const VERSION: u8 = 1;
/// `KNeoGpuName`: the logical device.
pub const NAME: &str = "NeoGpu";

/// `TNeoGpuControl`: `DoControl(function, a1, a2)`, a1 points at the op's struct unless noted.
pub mod control {
    pub const GET_PARAM: i32 = 1;
    pub const SET_PARAM: i32 = 2;
    pub const GEM_NEW: i32 = 3;
    pub const GEM_INFO: i32 = 4;
    /// a1 = handle (by value)
    pub const GEM_CLOSE: i32 = 5;
    pub const GEM_CPU_PREP: i32 = 6;
    /// a1 = handle (by value)
    pub const GEM_CPU_FINI: i32 = 7;
    pub const GEM_MADVISE: i32 = 8;
    pub const GEM_EXPORT: i32 = 9;
    pub const GEM_IMPORT: i32 = 10;
    pub const QUEUE_NEW: i32 = 11;
    /// a1 = queue id (by value)
    pub const QUEUE_CLOSE: i32 = 12;
    pub const QUEUE_QUERY: i32 = 13;
    pub const SUBMIT: i32 = 14;
    pub const WAIT_FENCE: i32 = 15;
    /// GPUINIT.EXE only (`ECapabilityCommDD`)
    pub const LOAD_FIRMWARE: i32 = 16;
    pub const SYNCOBJ_CREATE: i32 = 17;
    /// a1 = handle (by value)
    pub const SYNCOBJ_DESTROY: i32 = 18;
    pub const SYNCOBJ_RESET: i32 = 19;
    pub const SYNCOBJ_SIGNAL: i32 = 20;
    pub const SYNCOBJ_WAIT: i32 = 21;
    pub const SYNCOBJ_QUERY: i32 = 22;
    pub const SYNCOBJ_EXPORT: i32 = 23;
    pub const SYNCOBJ_IMPORT: i32 = 24;
}

/// `TNeoGpuRequest`: `DoRequest(function, status, a1)`.
pub mod request {
    /// a1 = `*mut TNeoGpuWait`: KErrNone when retired, KErrAbort if the submit faulted
    pub const NOTIFY_FENCE: i32 = 1;
    /// a1 = `*mut TNeoGpuSyncobjWait`
    pub const NOTIFY_SYNCOBJ: i32 = 2;
}
/// `KNeoGpuCancelFence`, `KNeoGpuCancelSyncobj`: DoCancel mask bits.
pub const CANCEL_FENCE: u32 = 1;
pub const CANCEL_SYNCOBJ: u32 = 2;

/// `TNeoGpuParamId`: `MSM_PARAM_*`, same numbers.
pub mod param {
    pub const GPU_ID: u32 = 1;
    pub const GMEM_SIZE: u32 = 2;
    pub const CHIP_ID: u32 = 3;
    /// Hz
    pub const MAX_FREQ: u32 = 4;
    pub const TIMESTAMP: u32 = 5;
    pub const GMEM_BASE: u32 = 6;
    pub const PRIORITIES: u32 = 7;
    pub const PP_PGTABLE: u32 = 8;
    pub const FAULTS: u32 = 9;
    pub const SUSPENDS: u32 = 0xa;
    pub const SYSPROF: u32 = 0xb;
    pub const COMM: u32 = 0xc;
    pub const CMDLINE: u32 = 0xd;
    pub const VA_START: u32 = 0xe;
    pub const VA_SIZE: u32 = 0xf;
    pub const UCHE_TRAP_BASE: u32 = 0x14;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuParam {
    pub i_pipe: u32,
    pub i_param: u32,
    pub i_value: u64,
    pub i_len: u32,
    pub i_pad: u32,
}

/// `KNeoGpuBo*` (`MSM_BO_*`). `BO_WC` (and `BO_UNCACHED`, taken as WC) needs no cache maintenance. `BO_CACHED` (GL5)
/// is CPU-cached; the Adreno doesn't snoop, so the kernel cleans it at every submit that lists it and invalidates it at
/// GEM_CPU_PREP: call `cpu_prep` before reading what the GPU wrote. `BO_CACHED_COHERENT` is refused (`KErrNotSupported`).
pub const BO_SCANOUT: u32 = 0x0000_0001;
pub const BO_GPU_READ_ONLY: u32 = 0x0000_0002;
pub const BO_CACHED: u32 = 0x0001_0000;
pub const BO_WC: u32 = 0x0002_0000;
pub const BO_UNCACHED: u32 = 0x0004_0000;
pub const BO_CACHED_COHERENT: u32 = 0x0008_0000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuGemNew {
    pub i_size: u64,
    pub i_flags: u32,
    pub i_handle: u32,
}

/// `TNeoGpuInfoId` (`MSM_INFO_*`).
pub mod info {
    pub const GET_OFFSET: u32 = 0;
    pub const GET_IOVA: u32 = 1;
    pub const SET_NAME: u32 = 2;
    pub const GET_NAME: u32 = 3;
    pub const SET_IOVA: u32 = 4;
    pub const GET_FLAGS: u32 = 5;
    pub const SET_METADATA: u32 = 6;
    pub const GET_METADATA: u32 = 7;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuGemInfo {
    pub i_handle: u32,
    pub i_info: u32,
    pub i_value: u64,
    pub i_len: u32,
    pub i_pad: u32,
}

pub const PREP_READ: u32 = 0x01;
pub const PREP_WRITE: u32 = 0x02;
pub const PREP_NO_SYNC: u32 = 0x04;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuCpuPrep {
    pub i_handle: u32,
    pub i_op: u32,
    /// relative ns (0 = poll); expiry is `KErrTimedOut`, a faulted submit `KErrAbort`
    pub i_timeout_ns: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuMadvise {
    pub i_handle: u32,
    pub i_madv: u32,
    pub i_retained: u32,
    pub i_pad: u32,
}

/// Export: in `i_handle`, out `i_chunk`; import: the reverse.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuShare {
    pub i_handle: u32,
    pub i_chunk: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuQueue {
    pub i_flags: u32,
    pub i_prio: u32,
    pub i_id: u32,
    pub i_pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuQueueQuery {
    pub i_data: u64,
    pub i_id: u32,
    pub i_param: u32,
    pub i_len: u32,
    pub i_pad: u32,
}

/// `MSM_SUBMIT_SYNCOBJ_IN/OUT` in `TNeoGpuSubmit::i_flags`: the in / out sync object arrays are used.
pub const SUBMIT_SYNCOBJ_IN: u32 = 0x0800_0000;
pub const SUBMIT_SYNCOBJ_OUT: u32 = 0x0400_0000;

pub const SUBMIT_BO_READ: u32 = 0x0001;
pub const SUBMIT_BO_WRITE: u32 = 0x0002;
pub const SUBMIT_BO_DUMP: u32 = 0x0004;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuSubmitBo {
    pub i_flags: u32,
    pub i_handle: u32,
    pub i_presumed: u64,
}

pub const CMD_BUF: u32 = 0x0001;
pub const CMD_IB_TARGET: u32 = 0x0002;
pub const CMD_CTX_RESTORE: u32 = 0x0003;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuSubmitCmd {
    pub i_type: u32,
    pub i_submit_idx: u32,
    pub i_submit_offset: u32,
    pub i_size: u32,
    pub i_pad: u32,
    /// must be 0 in v1 (softpin only)
    pub i_nr_relocs: u32,
    pub i_relocs: u64,
    pub i_iova: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuSubmit {
    pub i_flags: u32,
    /// out
    pub i_fence: u32,
    pub i_nr_bos: u32,
    pub i_nr_cmds: u32,
    pub i_bos: u64,
    pub i_cmds: u64,
    /// unused (-1)
    pub i_fence_fd: i32,
    pub i_queue_id: u32,
    pub i_in_syncobjs: u64,
    pub i_out_syncobjs: u64,
    pub i_nr_in_syncobjs: u32,
    pub i_nr_out_syncobjs: u32,
    pub i_syncobj_stride: u32,
    pub i_pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuWait {
    pub i_fence: u32,
    pub i_pad: u32,
    pub i_timeout_ns: i64,
    pub i_queue_id: u32,
    pub i_pad2: u32,
}

/// `iFlags` bit 0 = signaled.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuSyncobj {
    pub i_handle: u32,
    pub i_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuSyncobjRef {
    pub i_handle: u32,
    pub i_flags: u32,
    pub i_point: u64,
}

/// `MSM_SUBMIT_SYNCOBJ_RESET` in `TNeoGpuSyncobjRef::i_flags`: an in sync object, reset once its fence is taken.
pub const SYNCOBJ_REF_RESET: u32 = 0x1;
/// `DRM_SYNCOBJ_QUERY_FLAGS_LAST_SUBMITTED` in `TNeoGpuSyncobjArray::i_flags` (QUERY).
pub const SYNCOBJ_QUERY_LAST_SUBMITTED: u32 = 0x1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuSyncobjArray {
    pub i_handles: u64,
    pub i_points: u64,
    pub i_count: u32,
    pub i_flags: u32,
}

pub const WAIT_ALL: u32 = 0x1;
pub const WAIT_FOR_SUBMIT: u32 = 0x2;
pub const WAIT_AVAILABLE: u32 = 0x4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuSyncobjWait {
    pub i_handles: u64,
    pub i_points: u64,
    pub i_timeout_ns: i64,
    pub i_count: u32,
    pub i_flags: u32,
    /// out (wait-any)
    pub i_first_signaled: u32,
    pub i_pad: u32,
}

/// `TNeoGpuFwKind`: GPUINIT.EXE streams each image in pieces (at most [`FW_PIECE`] bytes), then [`fw::START`].
pub mod fw {
    pub const SQE: u32 = 1;
    pub const GMU: u32 = 2;
    pub const ZAP_MDT: u32 = 3;
    pub const ZAP_SEGMENT: u32 = 4;
    pub const START: u32 = 5;
}
/// The largest piece one LOAD_FIRMWARE takes.
pub const FW_PIECE: usize = 0x1_0000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TNeoGpuFirmware {
    pub i_kind: u32,
    pub i_segment: u32,
    pub i_offset: u32,
    pub i_len: u32,
    pub i_data: u64,
    pub i_total: u32,
    pub i_pad: u32,
}

// The C layout (8-byte aligned u64s): sizes and the offsets that alignment could move.
macro_rules! layout {
    ($t:ty, $size:expr $(, $f:ident = $off:expr)*) => {
        const _: () = assert!(core::mem::size_of::<$t>() == $size && core::mem::align_of::<$t>() == 8);
        $(const _: () = assert!(core::mem::offset_of!($t, $f) == $off);)*
    };
}
layout!(TNeoGpuParam, 24, i_value = 8, i_len = 16);
layout!(TNeoGpuGemNew, 16, i_flags = 8, i_handle = 12);
layout!(TNeoGpuGemInfo, 24, i_value = 8, i_len = 16);
layout!(TNeoGpuCpuPrep, 16, i_timeout_ns = 8);
layout!(TNeoGpuQueueQuery, 24, i_id = 8, i_len = 16);
layout!(TNeoGpuSubmitBo, 16, i_presumed = 8);
layout!(
    TNeoGpuSubmitCmd,
    40,
    i_nr_relocs = 20,
    i_relocs = 24,
    i_iova = 32
);
layout!(
    TNeoGpuSubmit,
    72,
    i_bos = 16,
    i_cmds = 24,
    i_fence_fd = 32,
    i_queue_id = 36,
    i_in_syncobjs = 40,
    i_out_syncobjs = 48,
    i_nr_in_syncobjs = 56,
    i_syncobj_stride = 64,
    i_pad = 68
);
layout!(TNeoGpuWait, 24, i_timeout_ns = 8, i_queue_id = 16);
layout!(TNeoGpuSyncobjRef, 16, i_point = 8);
layout!(
    TNeoGpuSyncobjArray,
    24,
    i_points = 8,
    i_count = 16,
    i_flags = 20
);
layout!(
    TNeoGpuSyncobjWait,
    40,
    i_points = 8,
    i_timeout_ns = 16,
    i_count = 24,
    i_first_signaled = 32
);
layout!(TNeoGpuFirmware, 32, i_len = 12, i_data = 16, i_total = 24);
// no u64: 4-aligned
const _: () = assert!(core::mem::size_of::<TNeoGpuMadvise>() == 16);
const _: () = assert!(core::mem::size_of::<TNeoGpuShare>() == 8);
const _: () = assert!(core::mem::size_of::<TNeoGpuQueue>() == 16);
const _: () = assert!(core::mem::size_of::<TNeoGpuSyncobj>() == 8);
