//! Std-hosted entry points for running the deterministic simulator in tests.
//!
//! The portable simulator lives in [`crate::sim`]. This module is deliberately
//! host-specific: it marks a thread as simulation-owned while hosted tests run,
//! checks determinism by replaying a seed in fresh OS threads, and intercepts a
//! few libc calls so std code cannot silently escape determinism.

#![allow(clippy::disallowed_macros)]

use core::{cell::Cell, future::Future};
use std::boxed::Box;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::sim;

// Public entry points.

/// Run a future to completion with std-hosted determinism guards installed.
///
/// This wraps [`sim::Runtime::block_on`] and is the normal entry point for DST
/// tests that execute inside a hosted process. While the future runs, this
/// marks the thread as inside simulation so OS thread spawns can be rejected.
pub fn block_on<F: Future>(runtime: &mut sim::Runtime, future: F) -> F::Output {
    let _guard = enter();
    runtime.block_on(future)
}

/// Run the same future factory twice and assert that both runs consume the same
/// deterministic RNG/scheduler trace.
///
/// Each pass runs on a fresh OS thread so thread-local std state is not shared
/// between the recording and replay passes.
pub fn check_determinism<M, F>(seed: u64, make_future: M) -> F::Output
where
    M: Fn() -> F + Clone + Send + 'static,
    F: Future + 'static,
    F::Output: Send + 'static,
{
    let first = make_future.clone();
    let log = std::thread::spawn(move || {
        let mut runtime = sim::Runtime::new(seed);
        block_on_recorded(&mut runtime, first()).1
    })
    .join()
    .map_err(|payload| panic_with_seed(seed, payload))
    .unwrap();

    std::thread::spawn(move || {
        let mut runtime = sim::Runtime::new(seed);
        let (output, check) = block_on_checked(&mut runtime, log, make_future());
        check.unwrap_or_else(|err| panic!("{err}"));
        output
    })
    .join()
    .map_err(|payload| panic_with_seed(seed, payload))
    .unwrap()
}

/// Like [`block_on`], and also record the runtime's determinism log, so a
/// later run can be checked against it with [`block_on_checked`].
///
/// Building block for harnesses that need their own threads, seeds or panic
/// handling instead of [`check_determinism`].
pub fn block_on_recorded<F: Future>(runtime: &mut sim::Runtime, future: F) -> (F::Output, sim::DeterminismLog) {
    runtime.enable_determinism_log();
    let output = block_on(runtime, future);
    let log = runtime
        .take_determinism_log()
        .expect("`enable_determinism_log` was called above");
    (output, log)
}

/// Like [`block_on`], and also check the run against a log recorded by
/// [`block_on_recorded`]. A diverging checkpoint panics inside the run; a run
/// that ends early is reported in the returned `Err`.
pub fn block_on_checked<F: Future>(
    runtime: &mut sim::Runtime,
    log: sim::DeterminismLog,
    future: F,
) -> (F::Output, Result<(), String>) {
    runtime.enable_determinism_check(log);
    let output = block_on(runtime, future);
    let check = runtime.finish_determinism_check();
    (output, check)
}

fn panic_with_seed(seed: u64, payload: Box<dyn core::any::Any + Send>) -> ! {
    eprintln!("note: run with --seed {seed} to reproduce this error");
    std::panic::resume_unwind(payload);
}

// Simulation thread context.

// Ambient hosted state used only while sim_std is driving a simulation runtime.
//
// The simulator itself stays explicit-handle based. This flag only marks the
// current OS thread as simulation-owned so host thread creation and randomness
// hooks can reject accidental escapes from deterministic simulation.
thread_local! {
    static IN_SIMULATION: Cell<bool> = const { Cell::new(false) };
}

#[must_use = "simulation runtime context exits immediately unless the guard is held"]
struct EnterGuard;

fn enter() -> EnterGuard {
    IN_SIMULATION.with(|current| {
        assert!(!current.replace(true), "nested hosted simulation block_on");
    });
    EnterGuard
}

fn in_simulation() -> bool {
    IN_SIMULATION.with(Cell::get)
}

impl Drop for EnterGuard {
    fn drop(&mut self) {
        IN_SIMULATION.with(|current| {
            assert!(current.replace(false), "simulation context guard dropped without enter");
        });
    }
}

// Thread hook.

// Hook Unix thread creation by interposing `pthread_attr_init`.
//
// `std::thread::Builder::spawn` initializes pthread attributes before creating
// the thread. Returning an error here while simulation is active makes hidden
// OS thread creation fail early, before host scheduling can affect replay.
// Outside simulation, this delegates to the real libc symbol through `RTLD_NEXT`.
#[cfg(unix)]
#[unsafe(no_mangle)]
#[inline(never)]
unsafe extern "C" fn pthread_attr_init(attr: *mut libc::pthread_attr_t) -> libc::c_int {
    // std::thread enters libc through pthread_attr_init on Unix. Refusing that
    // call while in simulation keeps hidden OS scheduling out of DST.
    if in_simulation() {
        eprintln!("attempt to spawn a system thread in simulation.");
        eprintln!("note: use simulator tasks instead.");
        return -1;
    }

    type PthreadAttrInit = unsafe extern "C" fn(*mut libc::pthread_attr_t) -> libc::c_int;
    static PTHREAD_ATTR_INIT: OnceLock<PthreadAttrInit> = OnceLock::new();
    let original = PTHREAD_ATTR_INIT.get_or_init(|| unsafe {
        // `RTLD_NEXT` skips this interposed function and finds the libc
        // implementation that would have been called without the simulator.
        let ptr = libc::dlsym(libc::RTLD_NEXT, c"pthread_attr_init".as_ptr().cast());
        assert!(!ptr.is_null(), "failed to resolve original pthread_attr_init");
        std::mem::transmute(ptr)
    });
    unsafe { original(attr) }
}

// Randomness syscall hooks.

// Hook OS randomness by interposing `getrandom`.
//
// Inside simulation, requests get bytes from one fixed-seed stream per process
// instead of the host OS, and a warning is printed so new callers stay visible.
//
// Why one stream per process, not one per run seed: the callers seen so far
// initialize process-wide state once (for example `ahash`'s hash key). Seeding
// per run would give that state whichever seed ran first, so a seed could behave
// differently in a campaign than when replayed alone. A fixed stream gives every
// process the same keys. Randomness drawn per run would still depend on run
// order; the warning is there to catch it.
//
// The backtrace is printed once per process: symbolizing it costs ~25ms, and a
// long DST campaign reopens the database thousands of times.
#[unsafe(no_mangle)]
#[inline(never)]
unsafe extern "C" fn getrandom(buf: *mut u8, buflen: usize, flags: u32) -> isize {
    static BACKTRACE_PRINTED: AtomicBool = AtomicBool::new(false);
    static HOST_ENTROPY: OnceLock<sim::Rng> = OnceLock::new();
    const HOST_ENTROPY_SEED: u64 = 0x5eed;

    if !in_simulation() {
        return unsafe { real_getrandom()(buf, buflen, flags) };
    }
    eprintln!("warning: randomness requested; using deterministic bytes");
    if !BACKTRACE_PRINTED.swap(true, Ordering::Relaxed) {
        eprintln!("{}", std::backtrace::Backtrace::force_capture());
    }
    let rng = HOST_ENTROPY.get_or_init(|| sim::Rng::new(HOST_ENTROPY_SEED));
    // SAFETY: the caller of `getrandom` guarantees `buf` is valid for `buflen` bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(buf, buflen) };
    for chunk in bytes.chunks_mut(size_of::<u64>()) {
        chunk.copy_from_slice(&rng.next_u64().to_le_bytes()[..chunk.len()]);
    }
    assert!(buflen <= isize::MAX as usize, "slice lengths never exceed isize::MAX");
    buflen as isize
}

#[cfg(target_os = "linux")]
fn real_getrandom() -> unsafe extern "C" fn(*mut u8, usize, u32) -> isize {
    type GetrandomFn = unsafe extern "C" fn(*mut u8, usize, u32) -> isize;
    static GETRANDOM: OnceLock<GetrandomFn> = OnceLock::new();
    *GETRANDOM.get_or_init(|| unsafe {
        let ptr = libc::dlsym(libc::RTLD_NEXT, c"getrandom".as_ptr().cast());
        assert!(!ptr.is_null(), "failed to resolve original getrandom");
        std::mem::transmute(ptr)
    })
}

#[cfg(target_os = "macos")]
fn real_getrandom() -> unsafe extern "C" fn(*mut u8, usize, u32) -> isize {
    unsafe extern "C" fn macos_getrandom(buf: *mut u8, buflen: usize, flags: u32) -> isize {
        if flags != 0 {
            return -1;
        }

        let mut filled = 0;
        while filled < buflen {
            let chunk_len = (buflen - filled).min(256);
            if unsafe { real_getentropy()(buf.add(filled).cast(), chunk_len) } != 0 {
                return -1;
            }
            filled += chunk_len;
        }
        buflen as isize
    }

    macos_getrandom
}

#[cfg(target_os = "macos")]
fn real_getentropy() -> unsafe extern "C" fn(*mut libc::c_void, usize) -> libc::c_int {
    type GetentropyFn = unsafe extern "C" fn(*mut libc::c_void, usize) -> libc::c_int;
    static GETENTROPY: OnceLock<GetentropyFn> = OnceLock::new();
    *GETENTROPY.get_or_init(|| unsafe {
        let ptr = libc::dlsym(libc::RTLD_NEXT, c"getentropy".as_ptr().cast());
        assert!(!ptr.is_null(), "failed to resolve original getentropy");
        std::mem::transmute(ptr)
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn real_getrandom() -> unsafe extern "C" fn(*mut u8, usize, u32) -> isize {
    compile_error!("unsupported OS for DST getrandom override");
}

// Hook `getentropy` and route it through the same deterministic path as
// `getrandom`.
//
// The 256-byte limit is part of the getentropy contract. Keeping this wrapper
// small means all entropy decisions stay centralized in `getrandom`.
#[unsafe(no_mangle)]
#[inline(never)]
unsafe extern "C" fn getentropy(buf: *mut u8, buflen: usize) -> i32 {
    if buflen > 256 {
        return -1;
    }
    if in_simulation() {
        eprintln!("warning: randomness requested; delegating to host OS");
        eprintln!("{}", std::backtrace::Backtrace::force_capture());
    }
    match unsafe { getrandom(buf, buflen, 0) } {
        -1 => -1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use crate::sim;

    use super::getentropy;

    #[test]
    #[cfg(unix)]
    fn runtime_forbids_system_thread_spawn() {
        let mut runtime = sim::Runtime::new(200);
        super::block_on(&mut runtime, async {
            let result = std::panic::catch_unwind(|| std::thread::Builder::new().spawn(|| {}));
            assert!(result.is_err());
        });
    }

    #[test]
    fn getentropy_delegates_to_host_randomness_outside_simulation() {
        let mut actual = [0u8; 24];
        unsafe {
            assert_eq!(getentropy(actual.as_mut_ptr(), actual.len()), 0);
        }
    }
}
