// SPDX-License-Identifier: Apache-2.0
//! ST0 PlatSec proof (`NEOSECK.EXE`, on C: with no capabilities; docs `apps/store.md`): what an installed app must
//! not do is refused with `KErrPermissionDenied`, and its own private directory works. One line per check,
//! `neoseck: <name> -> <err> ok|FAIL`, then `neoseck: N ok, M failed`. Exit code = failures.
#![no_std]

use e32::fs::{File, Fs, mode};
use e32::sys::err::{KERR_ALREADY_EXISTS, KERR_PERMISSION_DENIED};
use e32::{dprintln, sys};

e32::main!(main);

/// This EXE's SID is its uid3 (exes.txt), so this is its own private directory.
const OWN_DIR: &str = "C:\\private\\e000100c\\";
const OWN_FILE: &str = "C:\\private\\e000100c\\neoseck.tmp";

/// Create (and, if that wrongly works, delete again) a file; 0 on success.
fn create(fs: &Fs, path: &str) -> i32 {
    match File::replace(fs, path, mode::SHARE_EXCLUSIVE) {
        Ok(f) => {
            drop(f);
            fs.delete(path).err().unwrap_or(0)
        }
        Err(e) => e,
    }
}

fn main() -> i32 {
    let fs = match Fs::connect() {
        Ok(fs) => fs,
        Err(e) => {
            dprintln!("neoseck: can't connect to the file server: {}", e);
            return 1;
        }
    };
    let denied = [
        // \sys needs TCB to write
        ("sys-write", create(&fs, "C:\\sys\\bin\\neoseck.tmp")),
        // another SID's private directory (DTSRV's) needs AllFiles
        (
            "other-private",
            create(&fs, "C:\\private\\e0008003\\neoseck.tmp"),
        ),
        // \sys needs AllFiles to read
        ("sys-read", fs.read_dir("Z:\\sys\\bin\\").err().unwrap_or(0)),
        // a variant HAL function that checks WriteDeviceData; 0 hides the on-screen log, harmless if it ever passed
        ("hal-write", sys::ui::neo_console_set(false).min(0)),
    ];
    let (mut ok, mut failed) = (0, 0);
    let mut report = |name: &str, r: i32, want: i32| {
        let pass = r == want;
        if pass {
            ok += 1
        } else {
            failed += 1
        }
        dprintln!(
            "neoseck: {} -> {} {}",
            name,
            r,
            if pass { "ok" } else { "FAIL" }
        );
    };
    for (name, r) in denied {
        report(name, r, KERR_PERMISSION_DENIED);
    }
    // the positive control: its own private directory needs no capability
    let own = match fs.mkdir_all(OWN_DIR) {
        Ok(()) | Err(KERR_ALREADY_EXISTS) => create(&fs, OWN_FILE),
        Err(e) => e,
    };
    report("own-private", own, 0);
    dprintln!("neoseck: {} ok, {} failed", ok, failed);
    failed
}
