// SPDX-License-Identifier: Apache-2.0
//! DP2 on-target tests (`NEODISP1.EXE`, docs `hardware/display.md`): the NeoDisplay LDD's uAPI v1 on QEMU `virt`, whose
//! board side copies each present's damage into the ramfb framebuffer and ticks a 60 Hz timer. Reports like neotest:
//! `test <name> ... ok|FAILED: <why>` per test, then `NEODISP1 ok` and `neodisp1: P passed, F failed`. Exit code =
//! failures. Run with the command line `child`, it is the process the `process_death` test kills mid-present.
//! Each test opens and closes its own channel: the LDD takes one at a time.
#![no_std]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use e32::display::{Display, DisplayBuffer, NeoDisplay};
use e32::dprintln;
use e32::process::{self, Process};
use e32::request::wait_for_request;
use e32::sys::display::{self as d, TNeoDisplayFrame, TNeoDisplayInfo, TNeoDisplayRect};
use e32::sys::err::{KERR_ARGUMENT, KERR_CANCEL, KERR_IN_USE, KERR_NOT_READY, KERR_OVERFLOW};
use e32::sys::{TRequestStatus, ui};
use e32::time::sleep;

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

const TESTS: &[Test] = &[
    ("info", info),
    ("present", alloc_draw_present),
    ("damage", damage_only),
    ("not_ready", second_present_not_ready),
    ("free_busy", free_while_busy),
    ("notify", notify_in_use_and_cancel),
    ("vsync", vsync_interval),
    ("close_restores", close_restores),
    ("process_death", process_death_no_leak),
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
        dprintln!("NEODISP1 ok");
    }
    dprintln!(
        "neodisp1: {} passed, {} failed",
        TESTS.len() as i32 - failed,
        failed
    );
    failed
}

/// The channel, retried for up to a second while a closing one (a killed process's) is still being torn down.
fn open() -> Result<NeoDisplay, String> {
    let mut r = NeoDisplay::open();
    let mut waits = 0;
    while waits < 50 && r.as_ref().err() == Some(&KERR_IN_USE) {
        sleep(20_000);
        waits += 1;
        r = NeoDisplay::open();
    }
    if waits > 0 {
        dprintln!(
            "neodisp1: open waited {} ms for the last owner's close",
            waits * 20
        );
    }
    ok(r, "open")
}

const ALL: TNeoDisplayRect = TNeoDisplayRect {
    i_x: 0,
    i_y: 0,
    i_width: 0,
    i_height: 0,
};

fn rect(x: i32, y: i32, w: i32, h: i32) -> TNeoDisplayRect {
    TNeoDisplayRect {
        i_x: x,
        i_y: y,
        i_width: w,
        i_height: h,
    }
}

fn pattern(x: usize, y: usize, k: u32) -> u32 {
    (x as u32 & 0xff) | ((y as u32 & 0xff) << 8) | (k << 16)
}

fn draw(b: &mut DisplayBuffer, w: usize, h: usize, k: u32) {
    let stride = b.stride / 4;
    let px = b.pixels();
    for y in 0..h {
        for x in 0..w {
            px[y * stride + x] = pattern(x, y, k);
        }
    }
}

/// The boot framebuffer's pixel (the HAL's mode): on virt it is what ramfb shows, and a present copies into it.
fn screen(x: usize, y: usize) -> Result<u32, String> {
    let fb = ok(Display::current(), "HAL display")?;
    fb.pixel(x, y)
        .ok_or_else(|| format!("({x}, {y}) outside the HAL display"))
}

/// virt: the driver copies the damage (no scan-out), so the boot framebuffer shows what was presented.
fn copies(i: &TNeoDisplayInfo) -> bool {
    i.i_caps & d::CAP_SCANOUT == 0
}

fn info() -> Outcome {
    let disp = open()?;
    let i = ok(disp.info(), "info")?;
    // any board's screen (virt 539x1079, the Pixel 1080x2160): the HAL display check below pins it
    ensure(i.i_width > 0 && i.i_height > 0, || {
        format!("size {}x{}", i.i_width, i.i_height)
    })?;
    ensure(
        i.i_stride == i.i_width * 4
            && i.i_format == d::FORMAT_XRGB8888
            && i.i_refresh_milli_hz == 60_000
            && i.i_planes == 1
            && i.i_max_buffers == d::MAX_BUFFERS
            && i.i_caps & d::CAP_IMPORT != 0,
        || format!("{i:?}"),
    )?;
    let fb = ok(Display::current(), "HAL display")?;
    ensure(
        fb.width == i.i_width as usize && fb.height == i.i_height as usize,
        || format!("HAL {}x{}", fb.width, fb.height),
    )?;
    expect_err(NeoDisplay::open(), KERR_IN_USE, "a second channel")?;
    let f = ok(disp.frame(), "frame")?;
    ensure(f.i_serial == 0, || {
        format!("serial {} before a present", f.i_serial)
    })
}

fn alloc_draw_present() -> Outcome {
    let disp = open()?;
    let i = ok(disp.info(), "info")?;
    let (w, h) = (i.i_width as usize, i.i_height as usize);
    let mut a = ok(disp.alloc(), "alloc")?;
    let mut b = ok(disp.alloc(), "alloc 2")?;
    ensure(
        a.id != b.id && a.stride == i.i_stride as usize && a.size == a.stride * h,
        || {
            format!(
                "buffers {} {} stride {} size {}",
                a.id, b.id, a.stride, a.size
            )
        },
    )?;
    ensure(a.pixels().iter().all(|&p| p == 0), || "not zeroed".into())?;
    draw(&mut a, w, h, 0x11);
    draw(&mut b, w, h, 0x22);
    let s1 = ok(disp.present(a.id, ALL), "present")?;
    ensure(s1 == 1, || format!("first serial {s1}"))?;
    let f = ok(disp.wait_presented(s1), "wait presented")?;
    ensure(f.i_serial == s1 && f.i_time_ns != 0, || format!("{f:?}"))?;
    let g = ok(disp.frame(), "frame")?;
    ensure(g.i_serial == s1 && g.i_frame >= f.i_frame, || {
        format!("{g:?}")
    })?;
    // already on screen: completes at once
    ok(disp.wait_presented(s1), "wait presented again")?;
    if copies(&i) {
        for (x, y) in [(0, 0), (w - 1, h - 1), (123, 456)] {
            let p = screen(x, y)? & 0xff_ffff;
            ensure(p == pattern(x, y, 0x11), || {
                format!("screen ({x}, {y}) {p:#x}")
            })?;
        }
    }
    let s2 = ok(disp.present(b.id, ALL), "present 2")?;
    ensure(s2 == s1 + 1, || format!("serial {s2} after {s1}"))?;
    ok(disp.wait_presented(s2), "wait presented 2")?;
    if copies(&i) {
        let p = screen(200, 300)? & 0xff_ffff;
        ensure(p == pattern(200, 300, 0x22), || format!("screen {p:#x}"))?;
    }
    Ok(())
}

/// Only the damage reaches the screen on virt (it is all the driver copies); off-screen damage is a flip with no copy.
fn damage_only() -> Outcome {
    let disp = open()?;
    let i = ok(disp.info(), "info")?;
    let (w, h) = (i.i_width as usize, i.i_height as usize);
    let mut a = ok(disp.alloc(), "alloc")?;
    draw(&mut a, w, h, 0x33);
    let s = ok(disp.present(a.id, ALL), "present")?;
    ok(disp.wait_presented(s), "wait")?;
    draw(&mut a, w, h, 0x44); // the CPU writes into the shown buffer: only the damage is promised
    let s = ok(disp.present(a.id, rect(10, 20, 30, 40)), "present damage")?;
    ok(disp.wait_presented(s), "wait damage")?;
    if copies(&i) {
        let inside = screen(15, 25)? & 0xff_ffff;
        let outside = screen(100, 100)? & 0xff_ffff;
        ensure(
            inside == pattern(15, 25, 0x44) && outside == pattern(100, 100, 0x33),
            || format!("inside {inside:#x} outside {outside:#x}"),
        )?;
    }
    let s = ok(
        disp.present(a.id, rect(-50, -50, 10, 10)),
        "damage off screen",
    )?;
    ok(disp.wait_presented(s), "wait off screen")?;
    let s = ok(
        disp.present(a.id, rect(w as i32 - 5, h as i32 - 5, 50, 50)),
        "damage clipped",
    )?;
    ok(disp.wait_presented(s), "wait clipped")?;
    expect_err(disp.present(7, ALL), KERR_ARGUMENT, "present buffer 7")?;
    expect_err(disp.present(2, ALL), KERR_ARGUMENT, "present a free slot")
}

fn second_present_not_ready() -> Outcome {
    let disp = open()?;
    let a = ok(disp.alloc(), "alloc")?;
    let b = ok(disp.alloc(), "alloc 2")?;
    let mut refused = 0;
    for _ in 0..10 {
        // right after a frame boundary, so the next one is ~16 ms away
        ok(disp.wait_vsync(), "vsync")?;
        let s = ok(disp.present(a.id, rect(0, 0, 8, 8)), "present")?;
        match disp.present(b.id, rect(0, 0, 8, 8)) {
            Err(KERR_NOT_READY) => refused += 1,
            Err(e) => return Err(format!("second present: {e}")),
            Ok(s2) => ok(disp.wait_presented(s2), "wait 2").map(drop)?, // a frame boundary came in between
        }
        let f = ok(disp.wait_presented(s), "wait")?;
        ensure(f.i_serial >= s, || format!("{f:?} for {s}"))?;
        // on screen now: the next present goes through
        let s3 = ok(disp.present(b.id, rect(0, 0, 8, 8)), "present after")?;
        ok(disp.wait_presented(s3), "wait after")?;
    }
    dprintln!("neodisp1: second present refused {}/10", refused);
    ensure(refused >= 8, || format!("only {refused}/10 refused"))
}

fn free_while_busy() -> Outcome {
    let disp = open()?;
    let a = ok(disp.alloc(), "alloc")?;
    let b = ok(disp.alloc(), "alloc 2")?;
    let c = ok(disp.alloc(), "alloc 3")?;
    expect_err(disp.alloc(), KERR_OVERFLOW, "a fourth buffer")?;
    let s = ok(disp.present(a.id, ALL), "present a")?;
    expect_err(disp.free(a.id), KERR_IN_USE, "free a in flight or shown")?;
    ok(disp.wait_presented(s), "wait a")?;
    expect_err(disp.free(a.id), KERR_IN_USE, "free a on screen")?;
    let s = ok(disp.present(b.id, ALL), "present b")?;
    expect_err(disp.free(b.id), KERR_IN_USE, "free b in flight or shown")?;
    ok(disp.wait_presented(s), "wait b")?;
    ok(disp.free(a.id), "free a, replaced")?;
    expect_err(disp.free(a.id), KERR_ARGUMENT, "free a twice")?;
    expect_err(disp.present(a.id, ALL), KERR_ARGUMENT, "present a freed")?;
    ok(disp.free(c.id), "free c, never shown")?;
    expect_err(disp.free(9), KERR_ARGUMENT, "free 9")?;
    // the slot comes back; our old mappings stay valid (our own chunk handles)
    let mut a2 = ok(disp.alloc(), "alloc again")?;
    a2.pixels()[0] = 1;
    ensure(a2.id == a.id || a2.id == c.id, || {
        format!("new id {}", a2.id)
    })
}

fn notify_in_use_and_cancel() -> Outcome {
    let disp = open()?;
    let mut f1 = TNeoDisplayFrame::default();
    let mut f2 = TNeoDisplayFrame::default();
    let mut s1 = TRequestStatus::pending();
    let mut s2 = TRequestStatus::pending();
    // SAFETY: the frames and statuses outlive both requests: we wait for each below.
    unsafe {
        disp.notify_vsync(&mut f1, &mut s1);
        disp.notify_vsync(&mut f2, &mut s2);
    }
    let r2 = wait_for_request(&s2);
    let r1 = wait_for_request(&s1);
    ensure(r1 == 0 && r2 == KERR_IN_USE, || {
        format!("vsync twice: {r1} {r2}")
    })?;
    // a present that will never come, then cancelled
    // SAFETY: as above.
    unsafe { disp.notify_presented(1000, &mut f1, &mut s1) };
    sleep(50_000);
    ensure(s1.is_pending(), || format!("completed early: {}", s1.get()))?;
    disp.cancel(d::CANCEL_PRESENTED);
    let r = wait_for_request(&s1);
    ensure(r == KERR_CANCEL, || format!("cancel presented: {r}"))?;
    // SAFETY: as above.
    unsafe { disp.notify_vsync(&mut f1, &mut s1) };
    disp.cancel(d::CANCEL_VSYNC);
    let r = wait_for_request(&s1);
    ensure(r == KERR_CANCEL || r == 0, || format!("cancel vsync: {r}"))?;
    // both kinds free again
    ok(disp.wait_vsync(), "vsync after cancel").map(drop)
}

/// 60 frames by NotifyVsync: ~16.7 ms each (±2 ms) by the frames' own timestamps.
fn vsync_interval() -> Outcome {
    let disp = open()?;
    let first = ok(disp.wait_vsync(), "vsync")?;
    let (mut last, mut missed, mut min, mut max) = (first, 0u64, u64::MAX, 0u64);
    for _ in 0..60 {
        let f = ok(disp.wait_vsync(), "vsync")?;
        ensure(
            f.i_frame > last.i_frame && f.i_time_ns > last.i_time_ns,
            || format!("{f:?} after {last:?}"),
        )?;
        missed += f.i_frame - last.i_frame - 1;
        let d = (f.i_time_ns - last.i_time_ns) / (f.i_frame - last.i_frame);
        min = min.min(d);
        max = max.max(d);
        last = f;
    }
    let frames = last.i_frame - first.i_frame;
    let avg_us = (last.i_time_ns - first.i_time_ns) / frames / 1000;
    dprintln!(
        "neodisp1: vsync {} frames ({} missed), us avg {} min {} max {}",
        frames,
        missed,
        avg_us,
        min / 1000,
        max / 1000
    );
    ensure((14_667..=18_667).contains(&avg_us), || {
        format!("average {avg_us} us")
    })
}

fn free_ram() -> Result<i64, String> {
    sleep(100_000); // let the kernel's deferred deletes run
    Ok(i64::from(
        ok(ui::memory_info(), "memory info")?.i_free_ram_in_bytes,
    ))
}

/// Closing with a buffer on screen gives the screen back to the boot framebuffer; a new channel starts fresh.
fn close_restores() -> Outcome {
    let (w, h);
    let mut kept;
    {
        let disp = open()?;
        let i = ok(disp.info(), "info")?;
        (w, h) = (i.i_width as usize, i.i_height as usize);
        kept = ok(disp.alloc(), "alloc")?;
        draw(&mut kept, w, h, 0x55);
        let s = ok(disp.present(kept.id, ALL), "present")?;
        ok(disp.wait_presented(s), "wait")?;
        let s = ok(disp.present(kept.id, rect(0, 0, 4, 4)), "present in flight")?;
        ensure(s == 2, || format!("serial {s}"))?;
    } // closed with a buffer on screen and one present in flight
    // our mapping outlives the channel; the driver dropped its reference
    draw(&mut kept, w, h, 0x56);
    drop(kept);
    // the HAL's boot framebuffer works (direct-draw clients and the kernel console use it)
    let fb = ok(Display::current(), "HAL display after close")?;
    fb.blit(&[0x00ab_cdef; 4], 2, 0, 0, 2, 2);
    ensure(screen(1, 1)? & 0xff_ffff == 0xab_cdef, || {
        "the boot framebuffer doesn't take writes".into()
    })?;
    let disp = open()?;
    let f = ok(disp.frame(), "frame")?;
    ensure(f.i_serial == 0, || {
        format!("serial {} after a reopen", f.i_serial)
    })?;
    let i = ok(disp.info(), "info")?;
    ensure(i.i_width as usize == w && i.i_height as usize == h, || {
        format!("{i:?}")
    })?;
    let a = ok(disp.alloc(), "alloc")?;
    let s = ok(disp.present(a.id, ALL), "present")?;
    ensure(s == 1, || format!("serial {s} after a reopen"))?;
    ok(disp.wait_presented(s), "wait").map(drop)?;
    drop(disp);
    // 10 channels closed with 3 buffers (7 MB) each: a leak would show tens of MB
    let before = free_ram()?;
    for _ in 0..10 {
        let disp = open()?;
        let a = ok(disp.alloc(), "alloc")?;
        let _b = ok(disp.alloc(), "alloc 2")?;
        let _c = ok(disp.alloc(), "alloc 3")?;
        let s = ok(disp.present(a.id, ALL), "present")?;
        ok(disp.wait_presented(s), "wait")?;
    }
    let after = free_ram()?;
    dprintln!(
        "neodisp1: free RAM {} -> {} over 10 channel closes",
        before,
        after
    );
    ensure(before - after < 512 * 1024, || {
        format!("free RAM {before} -> {after}")
    })
}

/// `neodisp1 child`: owns the screen with a present in flight and a NotifyPresented that never completes, until the
/// parent kills it.
fn child() -> i32 {
    let Ok(disp) = NeoDisplay::open() else {
        return 1;
    };
    let (Ok(mut a), Ok(b)) = (disp.alloc(), disp.alloc()) else {
        return 2;
    };
    if let Ok(i) = disp.info() {
        draw(&mut a, i.i_width as usize, i.i_height as usize, 0x66);
    }
    let Ok(s) = disp.present(a.id, ALL) else {
        return 3;
    };
    if disp.wait_presented(s).is_err() {
        return 4;
    }
    let s = disp.present(b.id, ALL).unwrap_or(s);
    let mut f = TNeoDisplayFrame::default();
    let mut st = TRequestStatus::pending();
    // SAFETY: never returns while the request is pending: the parent kills this process.
    unsafe { disp.notify_presented(s + 100, &mut f, &mut st) };
    process::rendezvous(0);
    loop {
        sleep(1_000_000);
    }
}

fn kill_one_child() -> Outcome {
    let p = ok(Process::spawn("neodisp1", "child"), "spawn")?;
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
    dprintln!(
        "neodisp1: free RAM {} -> {} over 10 killed owners",
        before,
        after
    );
    // each child had 2 buffers (4.6 MB): a leak would show 46 MB
    ensure(before - after < 1024 * 1024, || {
        format!("free RAM {before} -> {after}")
    })?;
    // the next owner gets a working channel: both notifies (their kernel requests outlived the killed owners)
    let disp = open()?;
    let f = ok(disp.frame(), "frame")?;
    ensure(f.i_serial == 0, || format!("serial {}", f.i_serial))?;
    ok(disp.wait_vsync(), "vsync")?;
    let a = ok(disp.alloc(), "alloc")?;
    let s = ok(disp.present(a.id, ALL), "present")?;
    ok(disp.wait_presented(s), "presented").map(drop)
}
