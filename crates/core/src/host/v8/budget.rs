//! Provides budget, energy, timeout, and long-running logging facilities.
//!
//! These are all driven by [`start_watchdog`] for V8 modules
//! as V8 has no native notion of gas/fuel,
//! so we have to invent one using time and timeouts.

use super::env_on_isolate;
use super::error::RemoteTerminator;
use crate::host::wasmtime::{epoch_ticker, ticks_in_duration};
use core::ffi::c_void;
use core::ptr;
use core::time::Duration;
use spacetimedb_client_api_messages::energy::FunctionBudget;
use std::sync::{Arc, Mutex};
use v8::Isolate;

/// Starts a ticker that will terminate JS execution on `isolate`
/// when `budget` has been used up.
///
/// Every `callback_every` ticks, `callback` is called.
///
/// Dropping the returned guard stops the ticker.
/// Once the drop returns, the ticker can no longer request termination,
/// so a late request cannot leak into the next call.
#[must_use]
pub(super) fn start_watchdog(
    isolate: &mut Isolate,
    terminator: &RemoteTerminator,
    callback_every: u64,
    callback: InterruptCallback,
    budget: FunctionBudget,
) -> WatchdogGuard {
    let watchdog = Watchdog::default();
    // Host calls that block on I/O find the watchdog here to pause it.
    isolate.set_slot(watchdog.clone());

    run_timeout_and_cb_every(terminator, watchdog.clone(), callback_every, callback, budget);

    WatchdogGuard(watchdog)
}

/// Stops its call's ticker when dropped. See [`start_watchdog`].
pub(super) struct WatchdogGuard(Watchdog);

impl Drop for WatchdogGuard {
    fn drop(&mut self) {
        self.0.lock().done = true;
    }
}

/// Stops counting time against the budget of the running call, if any,
/// until the returned guard is dropped.
///
/// Used around host calls that wait on I/O rather than compute.
#[must_use]
pub(super) fn pause_watchdog(isolate: &Isolate) -> PauseGuard {
    let watchdog = isolate.get_slot::<Watchdog>().cloned();
    if let Some(w) = &watchdog {
        w.lock().paused += 1;
    }
    PauseGuard(watchdog)
}

/// Resumes counting time when dropped. See [`pause_watchdog`].
pub(super) struct PauseGuard(Option<Watchdog>);

impl Drop for PauseGuard {
    fn drop(&mut self) {
        if let Some(w) = &self.0 {
            w.lock().paused -= 1;
        }
    }
}

/// State shared between a V8 call and its ticker.
#[derive(Clone, Default)]
struct Watchdog(Arc<Mutex<WatchdogState>>);

#[derive(Default)]
struct WatchdogState {
    /// The call has returned; the ticker must stop without acting.
    done: bool,
    /// The number of host calls currently waiting on I/O.
    paused: u32,
}

impl Watchdog {
    fn lock(&self) -> std::sync::MutexGuard<'_, WatchdogState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A callback passed to [`v8::IsolateHandle::request_interrupt`].
pub(super) type InterruptCallback = extern "C" fn(v8::UnsafeRawIsolatePtr, *mut c_void);

/// An [`InterruptCallback`] used by `call_reducer`,
/// and called by a thread separate to V8 execution
/// every [`EPOCH_TICKS_PER_SECOND`] ticks (~every 1 second)
/// to log that the reducer is still running.
pub(super) extern "C" fn cb_log_long_running(mut isolate: v8::UnsafeRawIsolatePtr, _: *mut c_void) {
    let isolate = unsafe { Isolate::ref_from_raw_isolate_ptr_mut_unchecked(&mut isolate) };
    let Some(env) = env_on_isolate(isolate) else {
        // All we can do is log something.
        tracing::error!("`JsInstanceEnv` not set");
        return;
    };
    let database = env.instance_env.replica_ctx.database_identity;
    let reducer = env.instance_env.log_record_function().unwrap_or_default();
    let dur = env.reducer_start().elapsed();
    tracing::warn!(reducer, ?database, "JavaScript has been running for {dur:?}");
}

#[derive(thiserror::Error, Debug)]
#[error("Javascript module exceeded its execution time budget of {budget:?}")]
struct ExceededExecutionBudget {
    budget: Duration,
}

/// Spawns a ticker that will terminate execution
/// when `budget` has been used up.
///
/// Every `callback_every` ticks, `callback` is called.
fn run_timeout_and_cb_every(
    terminator: &RemoteTerminator,
    watchdog: Watchdog,
    callback_every: u64,
    callback: InterruptCallback,
    budget: FunctionBudget,
) {
    let terminator = terminator.clone();
    let timeout = budget_to_duration(budget);
    let max_ticks = ticks_in_duration(timeout);

    let mut num_ticks = 0u64;
    let mut busy_ticks = 0u64;
    epoch_ticker(move || {
        // Hold the lock while acting, so that nothing happens after the guard drops.
        let state = watchdog.lock();
        if state.done {
            return None;
        }
        num_ticks += 1;
        if state.paused == 0 {
            busy_ticks += 1;
        }

        // `request_interrupt` returns `false` once the isolate is gone.
        if num_ticks.is_multiple_of(callback_every) && !terminator.handle.request_interrupt(callback, ptr::null_mut()) {
            return None;
        }

        if busy_ticks >= max_ticks {
            // Execution still ongoing while budget has been exhausted.
            // Terminate V8 execution.
            // This implements "gas" for v8.
            terminator.terminate_execution(ExceededExecutionBudget { budget: timeout }.into());
        }

        Some(())
    });
}

/// Converts a [`FunctionBudget`] to a [`Duration`].
fn budget_to_duration(budget: FunctionBudget) -> Duration {
    budget.to_duration()
}

#[cfg(test)]
mod test {
    use super::super::to_value::test::with_scope;
    use super::*;
    use std::time::Instant;
    use v8::PinScope;

    extern "C" fn cb_noop(_: v8::UnsafeRawIsolatePtr, _: *mut c_void) {}

    fn budget(d: Duration) -> FunctionBudget {
        FunctionBudget::from_duration(d).unwrap()
    }

    /// Runs `src` and returns whether it was terminated.
    fn run(scope: &mut PinScope<'_, '_>, src: &str) -> bool {
        v8::tc_scope!(let tc, scope);
        let code = v8::String::new(tc, src).unwrap();
        let script = v8::Script::compile(tc, code, None).unwrap();
        let terminated = script.run(tc).is_none() && tc.has_terminated();
        tc.cancel_terminate_execution();
        terminated
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    #[test]
    fn watchdog_terminates_infinite_loop() {
        let rt = runtime();
        let _rt = rt.enter();
        with_scope(|scope| {
            let terminator = RemoteTerminator::new(scope);
            let start = Instant::now();
            let guard = start_watchdog(scope, &terminator, 1, cb_noop, budget(Duration::from_millis(200)));
            assert!(run(scope, "while (true) {}"));
            drop(guard);
            assert!(start.elapsed() < Duration::from_secs(5));
            let err = terminator.flag.clear().expect("termination reason should be set");
            assert!(err.is::<ExceededExecutionBudget>(), "{err}");
        });
    }

    #[test]
    fn watchdog_does_not_outlive_its_guard() {
        let rt = runtime();
        let _rt = rt.enter();
        with_scope(|scope| {
            let terminator = RemoteTerminator::new(scope);
            let guard = start_watchdog(scope, &terminator, 1, cb_noop, budget(Duration::from_millis(50)));
            assert!(!run(scope, "1 + 1"));
            drop(guard);
            // Long enough for the budget to run out, had the ticker kept going.
            std::thread::sleep(Duration::from_millis(200));
            assert!(!run(scope, "let x = 0; for (let i = 0; i < 1000; i++) { x += i; }"));
            assert!(terminator.flag.clear().is_none());
        });
    }

    #[test]
    fn paused_time_does_not_count() {
        let rt = runtime();
        let _rt = rt.enter();
        with_scope(|scope| {
            let terminator = RemoteTerminator::new(scope);
            let guard = start_watchdog(scope, &terminator, 1, cb_noop, budget(Duration::from_millis(100)));
            let paused = pause_watchdog(scope);
            // Stands in for a host call waiting on I/O.
            std::thread::sleep(Duration::from_millis(300));
            drop(paused);
            assert!(!run(scope, "1 + 1"));
            drop(guard);
            assert!(terminator.flag.clear().is_none());
        });
    }
}
