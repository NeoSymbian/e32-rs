// SPDX-License-Identifier: Apache-2.0
//! GX4 on-target tests (`NEOGPU1.EXE`, docs `hardware/gpu.md`): the NeoGpu LDD's uAPI v1 on QEMU `virt` (whose stub
//! GPU retires every submit at once from a DFC) and on the Pixel's Adreno 615 (after GPUINIT and the monitor's `gpu cp`):
//! every command buffer is CP_NOPs, and `hw_write` runs real CP_MEM_WRITEs on a real GPU only (as do `cached`'s GPU
//! half and `readback`'s 200 MB/s floor, GL5). Reports like neotest: `test <name> ... ok|FAILED: <why>` per test, then
//! `NEOGPU1 ok` or `neogpu1: P passed, F failed`. Exit code = failures. Run with the command line `child`, it is the
//! process the `process_death` test kills mid-use.
#![no_std]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use e32::chunk::Chunk;
use e32::dprintln;
use e32::gpu::Gpu;
use e32::process::{self, Process};
use e32::request::wait_for_request;
use e32::sys::err::{
    KERR_ARGUMENT, KERR_BAD_HANDLE, KERR_CANCEL, KERR_NOT_FOUND, KERR_NOT_SUPPORTED, KERR_TIMED_OUT,
};
use e32::sys::gpu::{
    self as g, TNeoGpuSubmitBo, TNeoGpuSubmitCmd, TNeoGpuSyncobjRef, TNeoGpuSyncobjWait,
    TNeoGpuWait, param,
};
use e32::sys::{TRequestStatus, ui};
use e32::time::{counter_us, fast_counter, fast_counter_hz, millis, sleep};

e32::main!(main);

type Outcome = Result<(), String>;
type Test = (&'static str, fn() -> Outcome);

fn ensure(ok: bool, why: impl FnOnce() -> String) -> Outcome {
    if ok { Ok(()) } else { Err(why()) }
}

fn ok<T>(r: Result<T, i32>, what: &str) -> Result<T, String> {
    r.map_err(|e| format!("{what}: {e}"))
}

fn expect_err<T>(r: Result<T, i32>, want: i32, what: &str) -> Outcome {
    match r {
        Err(e) if e == want => Ok(()),
        Err(e) => Err(format!("{what}: {e}, want {want}")),
        Ok(_) => Err(format!("{what}: succeeded, want {want}")),
    }
}

const MS: i64 = 1_000_000;
const SEC: i64 = 1_000_000_000;
const KB: u64 = 1024;

const TESTS: &[Test] = &[
    ("params", params),
    ("bo", bo_create_map_close),
    ("bad_handles", bad_handles),
    ("iova", iova_unique),
    ("export_import", export_import),
    ("submit", submit_and_wait),
    ("notify_fence", notify_fence),
    ("syncobj", syncobj_binary),
    ("timeline", syncobj_timeline),
    ("syncobj_submit", syncobj_in_out),
    ("syncobj_share", syncobj_export_import),
    ("timeouts", timeouts),
    ("channel_close", channel_close_no_leak),
    ("process_death", process_death_no_leak),
    ("hw_write", hw_write),
    ("cached", cached_bo),
    ("readback", readback),
];

fn main() -> i32 {
    if process::command_line().trim() == "child" {
        return child();
    }
    let mut failed = 0;
    for (name, test) in TESTS {
        match test() {
            Ok(()) => dprintln!("test {} ... ok", name),
            Err(why) => {
                failed += 1;
                dprintln!("test {} ... FAILED: {}", name, why);
            }
        }
    }
    if failed == 0 {
        dprintln!("NEOGPU1 ok");
    }
    dprintln!(
        "neogpu1: {} passed, {} failed",
        TESTS.len() as i32 - failed,
        failed
    );
    failed
}

fn open() -> Result<Gpu, String> {
    ok(Gpu::open(), "open")
}

/// PM4's odd-parity bit: 1 when `v` has an even number of ones.
const fn parity(v: u32) -> u32 {
    let v = v ^ (v >> 16);
    let v = v ^ (v >> 8);
    let v = v ^ (v >> 4);
    (0x9669 >> (v & 0xf)) & 1
}

/// An A6xx type-7 packet header: opcode `op`, `count` payload dwords.
const fn pkt7(op: u32, count: u32) -> u32 {
    0x7000_0000 | count | (parity(count) << 15) | (op << 16) | (parity(op) << 23)
}

const CP_NOP: u32 = 0x10;
const CP_MEM_WRITE: u32 = 0x3d;
const CP_MEM_TO_MEM: u32 = 0x73;

/// A new WC buffer whose every 64 bytes is one CP_NOP packet, so any 64-byte command in it is valid on the real GPU
/// too (the virt stub never reads it).
fn ib_new(gpu: &Gpu, size: u64) -> Result<u32, i32> {
    let h = gpu.gem_new(size, g::BO_WC)?;
    let m = gpu.map(h)?;
    // SAFETY: the chunk maps the whole buffer while `m` lives.
    let words =
        unsafe { core::slice::from_raw_parts_mut(m.base().cast::<u32>(), size as usize / 4) };
    for packet in words.chunks_mut(16) {
        packet[0] = pkt7(CP_NOP, 15);
    }
    Ok(h)
}

fn cmd(idx: u32, offset: u32, size: u32) -> TNeoGpuSubmitCmd {
    TNeoGpuSubmitCmd {
        i_type: g::CMD_BUF,
        i_submit_idx: idx,
        i_submit_offset: offset,
        i_size: size,
        ..TNeoGpuSubmitCmd::default()
    }
}

fn bo(handle: u32, flags: u32) -> TNeoGpuSubmitBo {
    TNeoGpuSubmitBo {
        i_flags: flags,
        i_handle: handle,
        i_presumed: 0,
    }
}

fn sref(handle: u32, point: u64) -> TNeoGpuSyncobjRef {
    TNeoGpuSyncobjRef {
        i_handle: handle,
        i_flags: 0,
        i_point: point,
    }
}

/// One submit on `queue` of a 64-byte command in buffer `h`.
fn submit_one(gpu: &Gpu, queue: u32, h: u32) -> Result<u32, i32> {
    gpu.submit(
        queue,
        &[bo(h, g::SUBMIT_BO_READ)],
        &[cmd(0, 0, 64)],
        &[],
        &[],
    )
}

fn params() -> Outcome {
    let gpu = open()?;
    let p = |id| ok(gpu.param(id), "param");
    ensure(p(param::PRIORITIES)? == 1, || "priorities".into())?;
    ensure(p(param::PP_PGTABLE)? == 1, || "pp_pgtable".into())?;
    let (start, size) = (p(param::VA_START)?, p(param::VA_SIZE)?);
    ensure(start > 0 && size >= 1 << 30, || {
        format!("va {start:#x} + {size:#x}")
    })?;
    let t0 = p(param::TIMESTAMP)?;
    sleep(2000);
    ensure(p(param::TIMESTAMP)? != t0, || {
        "timestamp stands still".into()
    })?;
    expect_err(gpu.param(0x99), KERR_NOT_SUPPORTED, "param 0x99")
}

fn bo_create_map_close() -> Outcome {
    let gpu = open()?;
    let h = ok(gpu.gem_new(64 * KB, g::BO_WC), "gem_new")?;
    ensure(h != 0, || "handle 0".into())?;
    ensure(
        ok(gpu.gem_info(h, g::info::GET_FLAGS), "flags")? == u64::from(g::BO_WC),
        || "flags".into(),
    )?;
    let a = ok(gpu.map(h), "map")?;
    // SAFETY: the chunk maps the whole 64 KB buffer while `a` lives.
    let words = unsafe { core::slice::from_raw_parts_mut(a.base().cast::<u32>(), 16 * 1024) };
    ensure(words.iter().all(|&w| w == 0), || "not zeroed".into())?;
    for (i, w) in words.iter_mut().enumerate() {
        *w = (i as u32).wrapping_mul(0x9e37_79b9);
    }
    let b = ok(gpu.map(h), "map again")?;
    ensure(a.handle() != b.handle(), || {
        "same chunk handle twice".into()
    })?;
    // SAFETY: as above, through the second handle.
    let back = unsafe { core::slice::from_raw_parts(b.base().cast::<u32>(), 16 * 1024) };
    ensure(
        back.iter()
            .enumerate()
            .all(|(i, &w)| w == (i as u32).wrapping_mul(0x9e37_79b9)),
        || "read back differs".into(),
    )?;
    ok(gpu.cpu_prep(h, g::PREP_READ | g::PREP_WRITE, 0), "cpu_prep")?;
    ok(gpu.cpu_fini(h), "cpu_fini")?;
    ok(gpu.gem_close(h), "close")?;
    // our chunk handles keep the pages after the close
    ensure(back[5] == 5u32.wrapping_mul(0x9e37_79b9), || {
        "mapping lost on close".into()
    })?;
    for f in [g::BO_CACHED, g::BO_UNCACHED] {
        let h = ok(gpu.gem_new(4 * KB, f), "cached/uncached as WC")?;
        ok(gpu.gem_close(h), "close")?;
    }
    expect_err(
        gpu.gem_new(4 * KB, g::BO_CACHED_COHERENT),
        KERR_NOT_SUPPORTED,
        "cached coherent",
    )?;
    expect_err(gpu.gem_new(0, g::BO_WC), KERR_ARGUMENT, "size 0")?;
    expect_err(
        gpu.gem_new(4 * KB, g::BO_WC | g::BO_CACHED),
        KERR_ARGUMENT,
        "two cache modes",
    )?;
    expect_err(gpu.gem_new(4 * KB, 0x100), KERR_ARGUMENT, "unknown flag")
}

fn bad_handles() -> Outcome {
    let gpu = open()?;
    expect_err(gpu.gem_close(0), KERR_BAD_HANDLE, "close 0")?;
    expect_err(gpu.gem_close(777), KERR_BAD_HANDLE, "close 777")?;
    expect_err(gpu.iova(777), KERR_BAD_HANDLE, "iova 777")?;
    expect_err(gpu.cpu_fini(777), KERR_BAD_HANDLE, "cpu_fini 777")?;
    expect_err(gpu.export(777), KERR_BAD_HANDLE, "export 777")?;
    let h = ok(gpu.gem_new(4 * KB, g::BO_WC), "gem_new")?;
    expect_err(gpu.gem_info(h, 99), KERR_ARGUMENT, "info 99")?;
    expect_err(
        gpu.gem_info(h, g::info::SET_IOVA),
        KERR_NOT_SUPPORTED,
        "set iova",
    )?;
    ok(gpu.gem_close(h), "close")?;
    expect_err(gpu.gem_close(h), KERR_BAD_HANDLE, "close twice")?;
    expect_err(submit_one(&gpu, 0, h), KERR_BAD_HANDLE, "submit closed")?;
    expect_err(gpu.syncobj_destroy(55), KERR_BAD_HANDLE, "syncobj 55")?;
    expect_err(
        gpu.syncobj_wait(&[55], None, 0, 0),
        KERR_BAD_HANDLE,
        "wait syncobj 55",
    )?;
    expect_err(gpu.queue_close(0), KERR_NOT_FOUND, "close queue 0")?;
    expect_err(gpu.queue_close(9), KERR_NOT_FOUND, "close queue 9")?;
    expect_err(gpu.import(-1), KERR_BAD_HANDLE, "import -1")?;
    expect_err(
        gpu.syncobj_import(0x1234),
        KERR_BAD_HANDLE,
        "syncobj import",
    )
}

fn iova_unique() -> Outcome {
    let gpu = open()?;
    let start = ok(gpu.param(param::VA_START), "va start")?;
    let end = start + ok(gpu.param(param::VA_SIZE), "va size")?;
    let sizes = [
        4 * KB,
        64 * KB,
        8 * KB,
        1024 * KB,
        12 * KB,
        4 * KB,
        256 * KB,
        20 * KB,
    ];
    let mut bos: Vec<(u32, u64, u64)> = Vec::new();
    for &s in &sizes {
        let h = ok(gpu.gem_new(s, g::BO_WC), "gem_new")?;
        bos.push((h, ok(gpu.iova(h), "iova")?, s));
    }
    // free one in the middle; a smaller buffer may take its place, never overlap another
    ok(gpu.gem_close(bos[2].0), "close")?;
    bos.remove(2);
    let h = ok(gpu.gem_new(4 * KB, g::BO_WC), "gem_new")?;
    bos.push((h, ok(gpu.iova(h), "iova")?, 4 * KB));
    for (i, &(h, va, s)) in bos.iter().enumerate() {
        ensure(va >= start && va + s <= end && va % 4096 == 0, || {
            format!("bo {h}: iova {va:#x} outside {start:#x}..{end:#x}")
        })?;
        for &(h2, va2, s2) in &bos[i + 1..] {
            ensure(va + s <= va2 || va2 + s2 <= va, || {
                format!("bo {h} {va:#x}+{s:#x} overlaps bo {h2} {va2:#x}+{s2:#x}")
            })?;
        }
    }
    // a second channel has its own address space: its own iovas may repeat ours
    let other = open()?;
    let h2 = ok(other.gem_new(4 * KB, g::BO_WC), "gem_new 2")?;
    ok(other.iova(h2), "iova 2")?;
    Ok(())
}

fn export_import() -> Outcome {
    let gpu = open()?;
    let h = ok(gpu.gem_new(8 * KB, g::BO_WC), "gem_new")?;
    let shared = ok(gpu.export(h), "export")?;
    ensure(ok(gpu.import(shared.handle()), "import")? == h, || {
        "re-import gave a new handle".into()
    })?;
    // another channel (as another process would) gets its own handle and its own GPU address, the same pages
    let other = open()?;
    let h2 = ok(other.import(shared.handle()), "import other")?;
    let a = ok(gpu.map(h), "map")?;
    let b = ok(other.map(h2), "map other")?;
    // SAFETY: both chunks map the 8 KB buffer.
    unsafe {
        a.base().cast::<u32>().add(100).write_volatile(0xfeed_beef);
        ensure(
            b.base().cast::<u32>().add(100).read_volatile() == 0xfeed_beef,
            || "the import doesn't share the pages".into(),
        )?;
    }
    ok(gpu.gem_close(h), "close")?;
    ok(other.gem_close(h2), "close other")?;
    let plain = ok(Chunk::create_global(4096), "plain chunk")?;
    expect_err(
        gpu.import(plain.handle()),
        KERR_BAD_HANDLE,
        "import a plain chunk (not a shared kernel chunk)",
    )
}

fn submit_and_wait() -> Outcome {
    let gpu = open()?;
    let h = ok(ib_new(&gpu, 4 * KB), "gem_new")?;
    let f1 = ok(submit_one(&gpu, 0, h), "submit")?;
    let f2 = ok(submit_one(&gpu, 0, h), "submit 2")?;
    ensure(f2 == f1 + 1, || format!("fences {f1} {f2}"))?;
    ok(gpu.wait_fence(0, f2, SEC), "wait")?;
    ok(gpu.wait_fence(0, f1, 0), "poll an old fence")?;
    expect_err(
        gpu.wait_fence(0, f2 + 100, 0),
        KERR_ARGUMENT,
        "future fence",
    )?;
    expect_err(gpu.wait_fence(7, 1, 0), KERR_NOT_FOUND, "no queue 7")?;
    ok(gpu.cpu_prep(h, g::PREP_WRITE, SEC), "cpu_prep after")?;
    // the checks on a submit's lists
    let one = [bo(h, g::SUBMIT_BO_READ)];
    expect_err(
        gpu.submit(0, &one, &[cmd(1, 0, 64)], &[], &[]),
        KERR_ARGUMENT,
        "cmd's bo index",
    )?;
    expect_err(
        gpu.submit(0, &one, &[cmd(0, 4032, 128)], &[], &[]),
        KERR_ARGUMENT,
        "cmd past the end",
    )?;
    expect_err(
        gpu.submit(0, &one, &[cmd(0, 2, 64)], &[], &[]),
        KERR_ARGUMENT,
        "unaligned cmd",
    )?;
    expect_err(
        gpu.submit(0, &one, &[cmd(0, 0, 0)], &[], &[]),
        KERR_ARGUMENT,
        "empty cmd",
    )?;
    let twice = [bo(h, g::SUBMIT_BO_READ), bo(h, g::SUBMIT_BO_WRITE)];
    expect_err(
        gpu.submit(0, &twice, &[cmd(0, 0, 64)], &[], &[]),
        KERR_ARGUMENT,
        "bo twice",
    )?;
    expect_err(
        gpu.submit(0, &[bo(h, 0x80)], &[cmd(0, 0, 64)], &[], &[]),
        KERR_ARGUMENT,
        "bo flags",
    )?;
    expect_err(
        gpu.submit(5, &one, &[cmd(0, 0, 64)], &[], &[]),
        KERR_NOT_FOUND,
        "no queue 5",
    )?;
    // another queue, then closed: its fences go with it
    let q = ok(gpu.queue_new(0, 0), "queue_new")?;
    ensure(q != 0, || "queue id 0".into())?;
    expect_err(gpu.queue_new(1, 0), KERR_ARGUMENT, "priority 1")?;
    let f = ok(submit_one(&gpu, q, h), "submit on q")?;
    ok(gpu.wait_fence(q, f, SEC), "wait on q")?;
    // a buffer closed while its submit may still run: the submit keeps it
    let h2 = ok(ib_new(&gpu, 4 * KB), "gem_new 2")?;
    let f = ok(submit_one(&gpu, q, h2), "submit h2")?;
    ok(gpu.gem_close(h2), "close h2 in flight")?;
    ok(gpu.wait_fence(q, f, SEC), "wait h2's")?;
    ok(gpu.queue_close(q), "queue_close")?;
    expect_err(gpu.wait_fence(q, f, 0), KERR_NOT_FOUND, "closed queue")
}

fn notify_fence() -> Outcome {
    let gpu = open()?;
    let h = ok(ib_new(&gpu, 4 * KB), "gem_new")?;
    let mut done = 0;
    for _ in 0..20 {
        let f = ok(submit_one(&gpu, 0, h), "submit")?;
        let mut w = TNeoGpuWait {
            i_fence: f,
            i_timeout_ns: SEC,
            ..TNeoGpuWait::default()
        };
        let mut st = TRequestStatus::pending();
        // SAFETY: `w` and `st` outlive the request: we wait for it below.
        unsafe { gpu.notify_fence(&mut w, &mut st) };
        let r = wait_for_request(&st);
        ensure(r == 0, || format!("notify fence {f}: {r}"))?;
        done += 1;
    }
    ensure(done == 20, || "count".into())
}

fn syncobj_binary() -> Outcome {
    let gpu = open()?;
    let s = ok(gpu.syncobj_create(false), "create")?;
    expect_err(
        gpu.syncobj_wait(&[s], None, 0, 0),
        KERR_ARGUMENT,
        "wait, no fence",
    )?;
    expect_err(
        gpu.syncobj_wait(&[s], None, 0, g::WAIT_FOR_SUBMIT),
        KERR_TIMED_OUT,
        "poll for submit",
    )?;
    ok(gpu.syncobj_signal(&[s], None), "signal")?;
    ok(gpu.syncobj_wait(&[s], None, 0, 0), "wait signaled")?;
    ok(gpu.syncobj_reset(&[s]), "reset")?;
    expect_err(
        gpu.syncobj_wait(&[s], None, 0, 0),
        KERR_ARGUMENT,
        "wait after reset",
    )?;
    let t = ok(gpu.syncobj_create(true), "create signaled")?;
    // any: index 1 (t) is signaled; all: s has no fence yet
    ensure(
        ok(
            gpu.syncobj_wait(&[s, t], None, 0, g::WAIT_FOR_SUBMIT),
            "any",
        )? == 1,
        || "first signaled".into(),
    )?;
    expect_err(
        gpu.syncobj_wait(&[s, t], None, 0, g::WAIT_FOR_SUBMIT | g::WAIT_ALL),
        KERR_TIMED_OUT,
        "all",
    )?;
    ok(gpu.syncobj_destroy(s), "destroy")?;
    ok(gpu.syncobj_destroy(t), "destroy t")?;
    expect_err(gpu.syncobj_destroy(s), KERR_BAD_HANDLE, "destroy twice")
}

fn syncobj_timeline() -> Outcome {
    let gpu = open()?;
    let t = ok(gpu.syncobj_create(false), "create")?;
    ok(gpu.syncobj_signal(&[t], Some(&mut [1])), "signal 1")?;
    ok(gpu.syncobj_signal(&[t], Some(&mut [3])), "signal 3")?;
    expect_err(
        gpu.syncobj_signal(&[t], Some(&mut [2])),
        KERR_ARGUMENT,
        "going back",
    )?;
    ok(
        gpu.syncobj_wait(&[t], Some(&[2]), 0, 0),
        "point 2 (covered by 3)",
    )?;
    expect_err(
        gpu.syncobj_wait(&[t], Some(&[4]), 0, 0),
        KERR_ARGUMENT,
        "point 4: nothing",
    )?;
    let mut q = [0u64];
    ok(gpu.syncobj_query(&[t], &mut q, 0), "query")?;
    ensure(q[0] == 3, || format!("query {}", q[0]))?;
    // point 5 from a submit, waited for asynchronously before it exists
    let h = ok(ib_new(&gpu, 4 * KB), "gem_new")?;
    let handles = [t];
    let points = [5u64];
    let mut w = TNeoGpuSyncobjWait {
        i_handles: handles.as_ptr() as u64,
        i_points: points.as_ptr() as u64,
        i_timeout_ns: 2 * SEC,
        i_count: 1,
        i_flags: g::WAIT_FOR_SUBMIT,
        i_first_signaled: 99,
        ..TNeoGpuSyncobjWait::default()
    };
    let mut st = TRequestStatus::pending();
    // SAFETY: `w`, the arrays and `st` outlive the request: we wait for it below.
    unsafe { gpu.notify_syncobj(&mut w, &mut st) };
    sleep(5000);
    ensure(st.is_pending(), || format!("completed early: {}", st.get()))?;
    ok(
        gpu.submit(
            0,
            &[bo(h, g::SUBMIT_BO_WRITE)],
            &[cmd(0, 0, 64)],
            &[],
            &[sref(t, 5)],
        ),
        "submit signal 5",
    )?;
    let r = wait_for_request(&st);
    ensure(r == 0 && w.i_first_signaled == 0, || {
        format!("notify: {r}, first {}", w.i_first_signaled)
    })?;
    ok(gpu.syncobj_query(&[t], &mut q, 0), "query")?;
    ensure(q[0] == 5, || format!("query after submit {}", q[0]))?;
    ok(
        gpu.syncobj_query(&[t], &mut q, g::SYNCOBJ_QUERY_LAST_SUBMITTED),
        "last",
    )?;
    ensure(q[0] == 5, || format!("last submitted {}", q[0]))?;
    // cancel a wait that would never end
    let points = [9u64];
    w.i_points = points.as_ptr() as u64;
    w.i_timeout_ns = 60 * SEC;
    // SAFETY: as above.
    unsafe { gpu.notify_syncobj(&mut w, &mut st) };
    gpu.cancel(g::CANCEL_SYNCOBJ);
    let r = wait_for_request(&st);
    ensure(r == KERR_CANCEL, || format!("cancel: {r}"))
}

fn syncobj_in_out() -> Outcome {
    let gpu = open()?;
    let h = ok(ib_new(&gpu, 4 * KB), "gem_new")?;
    let one = [bo(h, g::SUBMIT_BO_READ)];
    let c = [cmd(0, 0, 64)];
    let s = ok(gpu.syncobj_create(false), "create")?;
    let u = ok(gpu.syncobj_create(false), "create u")?;
    expect_err(
        gpu.submit(0, &one, &c, &[sref(s, 0)], &[]),
        KERR_ARGUMENT,
        "wait, no fence",
    )?;
    expect_err(
        gpu.submit(0, &one, &c, &[], &[sref(77, 0)]),
        KERR_BAD_HANDLE,
        "signal 77",
    )?;
    // a chain: each submit waits for the last one's out sync object (maybe still pending: the DFC races us)
    for i in 0..10 {
        let ins = if i == 0 {
            Vec::new()
        } else {
            alloc::vec![sref(s, 0)]
        };
        ok(gpu.submit(0, &one, &c, &ins, &[sref(u, 0)]), "chain submit")?;
        ok(gpu.syncobj_wait(&[u], None, SEC, 0), "chain wait")?;
        // the next waits on this one
        ok(gpu.syncobj_reset(&[s]), "reset")?;
        ok(
            gpu.submit(0, &one, &c, &[sref(u, 0)], &[sref(s, 0)]),
            "chain 2",
        )?;
    }
    ok(
        gpu.syncobj_wait(&[s, u], None, SEC, g::WAIT_ALL),
        "all done",
    )?;
    // an in sync object with the reset flag is empty afterwards
    let r = TNeoGpuSyncobjRef {
        i_handle: s,
        i_flags: g::SYNCOBJ_REF_RESET,
        i_point: 0,
    };
    let f = ok(gpu.submit(0, &one, &c, &[r], &[]), "submit reset")?;
    ok(gpu.wait_fence(0, f, SEC), "wait")?;
    expect_err(
        gpu.syncobj_wait(&[s], None, 0, 0),
        KERR_ARGUMENT,
        "reset by submit",
    )
}

fn syncobj_export_import() -> Outcome {
    let gpu = open()?;
    let s = ok(gpu.syncobj_create(false), "create")?;
    expect_err(gpu.syncobj_export(s), KERR_ARGUMENT, "export, no fence")?;
    let h = ok(ib_new(&gpu, 4 * KB), "gem_new")?;
    ok(
        gpu.submit(
            0,
            &[bo(h, g::SUBMIT_BO_READ)],
            &[cmd(0, 0, 64)],
            &[],
            &[sref(s, 0)],
        ),
        "submit",
    )?;
    let fence = ok(gpu.syncobj_export(s), "export")?;
    let other = open()?;
    let s2 = ok(other.syncobj_import(fence), "import")?;
    ok(other.syncobj_wait(&[s2], None, SEC, 0), "wait imported")?;
    expect_err(
        other.syncobj_import(other.channel().handle()),
        KERR_BAD_HANDLE,
        "a channel isn't a fence",
    )?;
    e32::sys::handle_close(fence);
    Ok(())
}

fn timeouts() -> Outcome {
    let gpu = open()?;
    let s = ok(gpu.syncobj_create(false), "create")?;
    let t0 = millis();
    expect_err(
        gpu.syncobj_wait(&[s], None, 30 * MS, g::WAIT_FOR_SUBMIT),
        KERR_TIMED_OUT,
        "30 ms",
    )?;
    let took = millis() - t0;
    ensure((25..2000).contains(&took), || {
        format!("30 ms wait took {took} ms")
    })?;
    // the asynchronous one times out too
    let handles = [s];
    let mut w = TNeoGpuSyncobjWait {
        i_handles: handles.as_ptr() as u64,
        i_timeout_ns: 20 * MS,
        i_count: 1,
        i_flags: g::WAIT_FOR_SUBMIT,
        ..TNeoGpuSyncobjWait::default()
    };
    let mut st = TRequestStatus::pending();
    // SAFETY: `w`, `handles` and `st` outlive the request.
    unsafe { gpu.notify_syncobj(&mut w, &mut st) };
    let r = wait_for_request(&st);
    ensure(r == KERR_TIMED_OUT, || format!("async: {r}"))
}

fn free_ram() -> Result<i64, String> {
    sleep(100_000); // let the kernel's deferred deletes run
    Ok(i64::from(
        ok(ui::memory_info(), "memory info")?.i_free_ram_in_bytes,
    ))
}

/// A channel used the way a client does, left with everything live when it closes.
fn busy_channel() -> Outcome {
    let gpu = open()?;
    let mut hs = Vec::new();
    for _ in 0..4 {
        hs.push(ok(ib_new(&gpu, 256 * KB), "gem_new")?);
    }
    let _map = ok(gpu.map(hs[0]), "map")?;
    let q = ok(gpu.queue_new(0, 0), "queue")?;
    let s = ok(gpu.syncobj_create(false), "syncobj")?;
    let bos: Vec<_> = hs.iter().map(|&h| bo(h, g::SUBMIT_BO_READ)).collect();
    for _ in 0..4 {
        ok(
            gpu.submit(q, &bos, &[cmd(0, 0, 64)], &[], &[sref(s, 0)]),
            "submit",
        )?;
    }
    Ok(())
}

fn channel_close_no_leak() -> Outcome {
    let keep = open()?; // the first channel stays open throughout
    let kept = ok(keep.gem_new(64 * KB, g::BO_WC), "gem_new")?;
    busy_channel()?;
    let before = free_ram()?;
    for _ in 0..50 {
        busy_channel()?;
    }
    let after = free_ram()?;
    ok(keep.iova(kept), "the other channel's buffer")?;
    // 50 rounds of 1 MB of buffers: a leak would show tens of MB
    ensure(before - after < 512 * 1024, || {
        format!("free RAM {before} -> {after}")
    })
}

/// `neogpu1 child`: busy, with a wait pending that never completes, until the parent kills it.
fn child() -> i32 {
    let Ok(gpu) = Gpu::open() else { return 1 };
    let mut hs = Vec::new();
    for _ in 0..4 {
        match ib_new(&gpu, 256 * KB) {
            Ok(h) => hs.push(h),
            Err(e) => return e,
        }
    }
    let map = gpu.map(hs[0]);
    let s = gpu.syncobj_create(false).unwrap_or(0);
    let bos: Vec<_> = hs.iter().map(|&h| bo(h, g::SUBMIT_BO_READ)).collect();
    let _ = gpu.submit(0, &bos, &[cmd(0, 0, 64)], &[], &[sref(s, 0)]);
    let handles = [s];
    let points = [7u64];
    let mut w = TNeoGpuSyncobjWait {
        i_handles: handles.as_ptr() as u64,
        i_points: points.as_ptr() as u64,
        i_timeout_ns: 3600 * SEC,
        i_count: 1,
        i_flags: g::WAIT_FOR_SUBMIT,
        ..TNeoGpuSyncobjWait::default()
    };
    let mut st = TRequestStatus::pending();
    // SAFETY: never returns while the request is pending: the parent kills this process.
    unsafe { gpu.notify_syncobj(&mut w, &mut st) };
    process::rendezvous(0);
    loop {
        sleep(1_000_000);
        if map.is_err() {
            break;
        }
    }
    0
}

/// One CP_MEM_WRITE of `value` to GPU address `to`, from 64 bytes at offset 64 of `ib` (a buffer from `ib_new`),
/// waited for.
fn mem_write(gpu: &Gpu, ib: u32, to: u64, value: u32) -> Outcome {
    let m = ok(gpu.map(ib), "map ib")?;
    // SAFETY: the chunk maps the whole buffer (4 KB, from ib_new) while `m` lives.
    let w = unsafe { core::slice::from_raw_parts_mut(m.base().cast::<u32>().add(16), 16) };
    w[..4].copy_from_slice(&[pkt7(CP_MEM_WRITE, 3), to as u32, (to >> 32) as u32, value]);
    w[4] = pkt7(CP_NOP, 11);
    let f = ok(
        gpu.submit(
            0,
            &[bo(ib, g::SUBMIT_BO_READ | g::SUBMIT_BO_WRITE)],
            &[cmd(0, 64, 64)],
            &[],
            &[],
        ),
        "submit",
    )?;
    ok(gpu.wait_fence(0, f, SEC), "wait")
}

fn word(gpu: &Gpu, h: u32, at: usize) -> Result<u32, String> {
    let m = ok(gpu.map(h), "map")?;
    // SAFETY: `at` is inside the 4 KB buffer, mapped while `m` lives.
    Ok(unsafe { m.base().cast::<u32>().add(at).read_volatile() })
}

/// The real GPU only (chip id != 0; the virt stub runs no commands): a command buffer's CP_MEM_WRITE lands in the
/// channel's buffer, and another channel's write to the same GPU address goes through its own page table, never into
/// the first channel's buffer.
fn hw_write() -> Outcome {
    let a = open()?;
    if ok(a.param(param::CHIP_ID), "chip id")? == 0 {
        return Ok(());
    }
    let b = open()?;
    let ha = ok(ib_new(&a, 4 * KB), "gem_new a")?;
    let hb = ok(ib_new(&b, 4 * KB), "gem_new b")?;
    let (va, vb) = (ok(a.iova(ha), "iova a")?, ok(b.iova(hb), "iova b")?);
    mem_write(&a, ha, va + 0x200, 0x600d_000a)?;
    let got = word(&a, ha, 0x80)?;
    ensure(got == 0x600d_000a, || format!("a wrote {got:#x}"))?;
    mem_write(&b, hb, va + 0x200, 0x600d_000b)?;
    let got = word(&a, ha, 0x80)?;
    ensure(got == 0x600d_000a, || {
        format!("b's write reached a: {got:#x}")
    })?;
    if va == vb {
        let got = word(&b, hb, 0x80)?;
        ensure(got == 0x600d_000b, || format!("b wrote {got:#x}"))?;
    }
    Ok(())
}

fn kill_one_child() -> Outcome {
    let p = ok(Process::spawn("neogpu1", "child"), "spawn")?;
    let mut rv = TRequestStatus::pending();
    let mut exit = TRequestStatus::pending();
    // SAFETY: both statuses are waited for below, before they go out of scope.
    unsafe {
        p.logon(&mut rv, true);
        p.logon(&mut exit, false);
    }
    p.resume();
    let r = wait_for_request(&rv);
    if r != 0 {
        let _ = wait_for_request(&exit);
        return Err(format!("child: {r}"));
    }
    p.kill(42);
    let r = wait_for_request(&exit);
    ensure(r == 42, || format!("child exit {r}"))
}

fn process_death_no_leak() -> Outcome {
    kill_one_child()?;
    let before = free_ram()?;
    for _ in 0..10 {
        kill_one_child()?;
    }
    let after = free_ram()?;
    // a process's own overhead varies a little; its 1 MB of buffers a round would show as 10 MB
    ensure(before - after < 1024 * 1024, || {
        format!("free RAM {before} -> {after}")
    })
}

/// GL5: a cached buffer. Everywhere: GEM_NEW takes `BO_CACHED`, GET_FLAGS reports it, it maps zeroed, CPU_PREP and
/// CPU_FINI answer. On the real GPU the driver's maintenance makes both directions right with no help from the user:
/// the CP runs a command buffer the CPU wrote into the cached buffer (cleaned at SUBMIT) and copies a word the CPU
/// wrote there into a WC buffer; it writes a word whose line the CPU had cached, and after CPU_PREP the CPU reads the
/// GPU's value, not its stale line.
fn cached_bo() -> Outcome {
    let gpu = open()?;
    let h = ok(gpu.gem_new(4 * KB, g::BO_CACHED), "gem_new")?;
    ensure(
        ok(gpu.gem_info(h, g::info::GET_FLAGS), "flags")? == u64::from(g::BO_CACHED),
        || "flags".into(),
    )?;
    let m = ok(gpu.map(h), "map")?;
    // SAFETY: the chunk maps the whole 4 KB buffer while `m` lives.
    let w = unsafe { core::slice::from_raw_parts_mut(m.base().cast::<u32>(), 1024) };
    ensure(w.iter().all(|&x| x == 0), || "not zeroed".into())?;
    ok(
        gpu.cpu_prep(h, g::PREP_READ | g::PREP_WRITE, SEC),
        "cpu_prep",
    )?;
    ok(gpu.cpu_fini(h), "cpu_fini")?;
    if ok(gpu.param(param::CHIP_ID), "chip id")? == 0 {
        return Ok(());
    }
    let out = ok(ib_new(&gpu, 4 * KB), "gem_new wc")?;
    let (va, vo) = (ok(gpu.iova(h), "iova")?, ok(gpu.iova(out), "iova wc")?);
    let (src, dst, gpu_dst) = (va + 0x400, vo + 0x200, va + 0x800);
    w[0x100] = 0xcafe_0001; // the word the GPU copies
    // the 64-byte command at offset 64: copy src -> dst, write gpu_dst, pad with a NOP
    w[16..32].copy_from_slice(&[
        pkt7(CP_MEM_TO_MEM, 5),
        0,
        dst as u32,
        (dst >> 32) as u32,
        src as u32,
        (src >> 32) as u32,
        pkt7(CP_MEM_WRITE, 3),
        gpu_dst as u32,
        (gpu_dst >> 32) as u32,
        0x600d_000c,
        pkt7(CP_NOP, 5),
        0,
        0,
        0,
        0,
        0,
    ]);
    // SAFETY: inside the mapped buffer; pulls gpu_dst's line into the CPU's cache (a zero)
    let stale = unsafe { core::ptr::read_volatile(&w[0x200]) };
    let f = ok(
        gpu.submit(
            0,
            &[
                bo(h, g::SUBMIT_BO_READ | g::SUBMIT_BO_WRITE),
                bo(out, g::SUBMIT_BO_WRITE),
            ],
            &[cmd(0, 64, 64)],
            &[],
            &[],
        ),
        "submit",
    )?;
    ok(gpu.wait_fence(0, f, SEC), "wait")?;
    let got = word(&gpu, out, 0x80)?;
    ensure(got == 0xcafe_0001, || {
        format!("GPU read {got:#x} from the CPU's write")
    })?;
    ok(gpu.cpu_prep(h, g::PREP_READ, SEC), "cpu_prep after")?;
    // SAFETY: inside the mapped buffer.
    let got = unsafe { core::ptr::read_volatile(&w[0x200]) };
    ensure(got == 0x600d_000c, || {
        format!("CPU read {got:#x} (before {stale:#x}) of the GPU's write")
    })
}

/// GL5(5): the CPU's read speed of a 4 MB buffer, WC against CACHED (each cached pass after a CPU_PREP, its
/// invalidate counted in). Logs `neogpu1: read-back wc N MB/s, cached N MB/s`; on the real GPU cached must reach
/// 200 MB/s.
fn readback() -> Outcome {
    const SIZE: usize = 4 << 20;
    let gpu = open()?;
    let hz = fast_counter_hz();
    let rate = |flags: u32, rounds: u32| -> Result<u32, String> {
        let h = ok(gpu.gem_new(SIZE as u64, flags), "gem_new")?;
        let m = ok(gpu.map(h), "map")?;
        // SAFETY: the chunk maps the whole buffer while `m` lives.
        let words = unsafe { core::slice::from_raw_parts(m.base().cast::<u64>(), SIZE / 8) };
        let mut sum = 0u64;
        let t0 = fast_counter();
        for _ in 0..rounds {
            ok(gpu.cpu_prep(h, g::PREP_READ, SEC), "cpu_prep")?;
            for w in words {
                // SAFETY: inside the mapped buffer.
                sum = sum.wrapping_add(unsafe { core::ptr::read_volatile(w) });
            }
        }
        let us = counter_us(t0, fast_counter(), hz).max(1);
        drop(m);
        ok(gpu.gem_close(h), "close")?;
        ensure(sum == 0, || "not zeroed".into())?;
        Ok((SIZE as u64 * u64::from(rounds) / u64::from(us)) as u32) // bytes per us = MB/s
    };
    let wc = rate(g::BO_WC, 1)?;
    let cached = rate(g::BO_CACHED, 8)?;
    dprintln!("neogpu1: read-back wc {} MB/s, cached {} MB/s", wc, cached);
    if ok(gpu.param(param::CHIP_ID), "chip id")? == 0 {
        return Ok(());
    }
    ensure(cached >= 200, || format!("cached {cached} MB/s"))
}
