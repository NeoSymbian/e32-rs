# e32-rs

Rust for the Symbian EKA2 user side, part of [NeoSymbian](https://github.com/NeoSymbian).

The crates here build `no_std` Rust for the NeoSymbian user-side ABI: 32-bit ARMv8-A AArch32, ARM state, VFP/NEON
inside functions, soft-float calling convention (`targets/armv8a-neosymbian-eabi.json`; docs `user-side-smp.md` US4).
They run on the Google Pixel 3a XL and on QEMU `virt`, both under the
[AArch64 kernel](https://github.com/NeoSymbian/kernel), through [NeoSymbian/build](https://github.com/NeoSymbian/build).

The full plan is in [rust-integration.md](https://github.com/NeoSymbian/docs/blob/main/user-side/rust-integration.md).

## Status

**R3 is done: IPC servers in Rust.** `e32::server` is the Rust `CServer2`: `Server::create`, an async
`receive`, `Message` (read and write the client's 8- and 16-bit descriptors, complete exactly once, panic a bad
client), and `serve` over a `Service` trait (connect with version check, per-session state, disconnect). Tested both
ways on QEMU (first on Syborg, on `virt` with our AArch64 kernel since 2026-11-21):

```
test fs_dirs ... ok         (drives, C: volume size, Z:\sys\bin listed; on C: mkdir, list, rename, delete, rmdir)
test ipc_server ... ok      (NeoEcho on a server thread, a Rust client with two sessions)
neotest: 8 passed, 0 failed
neocli: version_refused ... ok        (NEOCLI.EXE: plain C++ RProcess/RSessionBase/TIpcArgs, another process)
neocli: add / reverse8 / upper16 / write_at / overflow / unknown_function / session_count ... ok
neosrv: done                          (NEOSRV.EXE, the Rust server, exits when its last session closes)
neocli: server exited Kill 0
neocli: 10 passed, 0 failed
```

`TIpcArgs` borrows the descriptors it points at, so a descriptor that dies before the send is a compile error.

**R2: the `e32` core.** Rust programs on the 2010 Symbian user side have:
- a heap behind `alloc`, in a private chunk that grows on demand;
- request waiting, timers, and a small async runtime that replaces Symbian's active objects;
- threads, mutexes and semaphores;
- client-server IPC, with a Rust file-server client.

They also load from the C: drive, not only the ROM. The on-device suite `NEOTEST.EXE` (first run on QEMU Syborg; CI runs it on `virt`):

```
test alloc ... ok          (Vec, String, Box, and a 2 MB block, so the heap grew past its first 64 KB)
test timer ... ok          (100 ms = 11 ticks, 200 ms = 20 ticks)
test async ... ok          (two 100 ms delays joined in block_on take 11 ticks, not 22)
test threads ... ok        (4 threads × 250 increments under a kernel mutex = 1000; exit codes 10..13)
test semaphore ... ok      (10 rounds of ping-pong between two threads)
test fs ... ok             (C:\neotest.txt written, read back, sized and reopened through the file server)
neotest: 6 passed, 0 failed
```

R1 (`NEOR1.EXE` exits 42; `NEOPANIC.EXE` panics with category `RUST`) and R0 (`NEOHELLO.EXE`) still run.
`NEOR1C.EXE` is `neor1` installed on C:. **R5**, the Rust UI server, followed in NeoSymbian/neoui.

## Crates

| Crate | What |
|---|---|
| `e32-sys` | Raw executive calls. Numbers come from `src/execs.rs`, generated from the kernel's `execs.txt` by `tools/gen_execs.py`; all 315 match the 2010 `genexec.pl`. Also here: the kernel ABI types (`TRequestStatus`, `TChunkCreate`, the 64-byte thread create info, the `TPtrC8`/`TPtr8`/`TPtrC16`/`TPtr16` descriptors, `TIpcArgs`, `TVersion`, `RMessage2`, `SIpcCopyInfo`) and the `SessionSendSync`/`MessageIpcCopy` stubs, which pass extended arguments in r4–r8 like `uc_exec.cia` |
| `e32` | The program-facing API. `dprintln!`; `process::{exit, panic}`; `e32::main!` (`E32Main`, heap set-up, panic handler with category `RUST`). `heap`: the global allocator. `request::wait_for_request`. `time::{Timer, sleep, delay, ticks}`. `rt::{block_on, join}`. `thread::spawn`/`join`. `sync::{Mutex, Semaphore}`. `ipc::Session`. `server::{Server, Message, Service, serve}`. `process::rendezvous`. `fs::{Fs, File}`. For a window server (R5): `display::Display` (frame buffer from the HAL; DP2: `display::NeoDisplay`, the NeoDisplay LDD), `event::EventHook` (raw input), `rt::select`, `time::millis`, and feature `critical-section` (a kernel-mutex implementation, for Slint). For apps (R6): `process::Process::spawn` (the loader), `chunk::Chunk` (global shared memory), `Session::send` (async IPC), `Message::complete_with_handle`, `server::dispatch`, `time::now` |
| `neotest` | The on-device test suite (R2 + R3) |
| `neoseck` | ST0: `NEOSECK.EXE` on C: with no capabilities; PlatSec must refuse it `\sys` (write and read), another SID's private directory and a WriteDeviceData HAL call with `KErrPermissionDenied`, while its own private directory works |
| `neogpu1` | GX4: `NEOGPU1.EXE`, the NeoGpu LDD (`e32::gpu`, uAPI v1) on QEMU `virt`'s stub GPU: buffers, GPU addresses, export/import, submits and fences, sync objects (binary, timeline, shared), timeouts, and no leaks when a channel closes or a process dies |
| `neodisp1` | DP2: `NEODISP1.EXE`, the NeoDisplay LDD (`e32::display::NeoDisplay`, uAPI v1) on QEMU `virt`: info, buffers, presents and their damage, one present in flight (`KErrNotReady`), vsync pacing (~16.7 ms), freeing a busy buffer refused, the boot framebuffer back on close, and no leaks when a channel closes or its owner is killed |
| `neoecho`, `neosrv` | R3: the NeoEcho test service, and `NEOSRV.EXE` serving it as its own process |
| `symbian/neocli.cpp` | R3: the C++ client (euser only), built as `NEOCLI.EXE` with no Rust linked |
| `neor1`, `neopanic` | R1 test programs |
| `rust-hello` | R0 spike, called from C++ glue |

The EXEs are listed in `symbian/exes.txt` (name, uid3, staticlib or `-`, optional C++ file, optional `drive=c`), which NeoSymbian/build's
`emitter/build_rust_exe.py` reads.

## Building

`rust-toolchain.toml` pins a nightly with `rust-src`. The targets in `targets/` are custom (no_std
`armv8a-neosymbian-eabi`, and its std twin `armv8a-symbian-eabi` for the browser), so `core` is built from source.
Other repos keep byte-identical copies of the JSON.

```sh
cargo arm      # Symbian staticlibs -> target/armv8a-neosymbian-eabi/release/lib*.a
cargo clippy-arm --workspace -- -D warnings
cargo test -p e32-sys -p e32      # host unit tests
python3 tools/gen_execs.py ../oss.FCL.sf.os.kernelhwsrv/kernel/eka/kernel/execs.txt   # regenerate execs.rs
```

To run them on QEMU `virt` (needs Docker; the CI in `.github/workflows/virt.yml` does exactly this):

```sh
git clone https://github.com/NeoSymbian/build && cd build
mkdir -p rust && cp ../e32-rs/target/armv8a-neosymbian-eabi/release/lib*.a ../e32-rs/symbian/{exes.txt,neocli.cpp,neotrap.cpp,neobench.cpp} rust/
./neo fetch && ./neo rom && ./neo kernel qemu
python3 ../kernel/baseport/arm64/tools/test-fshell-qemu.py 900 --cdrive "$BUILD_VOLUME" --run neohello --run neotest --run neowb1
```

**ABI rule:** never use an `eabihf` target. The Symbian user side passes floating-point values in integer registers;
`eabihf` passes them in VFP registers and breaks every call into a Symbian library.

## License

Apache-2.0.
