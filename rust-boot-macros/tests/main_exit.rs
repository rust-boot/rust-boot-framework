//! `#[rust_boot_framework::main]` must report failure through `ExitCode`, **not**
//! `std::process::exit`.
//!
//! Why this is testable behavior and not style: `process::exit` terminates the
//! process without running *any* destructor — including the tokio runtime's.
//! Dropping the runtime is what joins the workers and drops still-pending task
//! futures, and a future parked on an `.await` while holding a transaction guard
//! is exactly where ADR-0015's rollback lives (the guard never awaits, so `Drop`
//! *is* the rollback). This test spawns such a task on the failing startup path
//! and asserts its destructor ran — which is impossible if the entry point exits
//! instead of returning.
//!
#![allow(clippy::new_without_default)] // Fixture constructors drive the lifecycle, not a public API.
//!
//! One `#[test]` function, on purpose: `linkme` slices, these atomics, and the
//! process-global subscriber are per-binary, so the cases cannot run in parallel
//! (the discipline already used across this workspace's fixture suites).

use std::sync::atomic::{AtomicBool, Ordering};

use rust_boot_core::{component, Lifecycle, LifecycleError};
use rust_boot_macros::main as rust_boot_main;

/// True while the failing-startup mode is armed.
static FAIL_START: AtomicBool = AtomicBool::new(false);
/// Set only by `Drop` — the observable proof the runtime was shut down.
static GUARD_DROPPED: AtomicBool = AtomicBool::new(false);
/// Set once the spawned task has been polled to its `await` point. Without this,
/// the async block's locals do not exist yet (an unpolled future owns nothing to
/// drop), so `GUARD_DROPPED` would be meaningless.
static TASK_POLLED: AtomicBool = AtomicBool::new(false);
/// Set by the `#[main]` body, to prove the success path really ran.
static BODY_RAN: AtomicBool = AtomicBool::new(false);

/// Stands in for a transaction guard: cleanup that lives entirely in `Drop`
/// (ADR-0015 — the guard must not await, so rollback happens on drop).
struct PendingGuard;

impl Drop for PendingGuard {
    fn drop(&mut self) {
        GUARD_DROPPED.store(true, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct Flaky;

#[component(lifecycle)]
impl Flaky {
    pub fn new() -> Self {
        Flaky
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for Flaky {
    async fn start(&self) -> Result<(), LifecycleError> {
        if FAIL_START.load(Ordering::SeqCst) {
            // A task still outstanding when startup fails. Nothing else will
            // ever poll it: only the runtime's own teardown can drop it.
            tokio::spawn(async move {
                let _guard = PendingGuard;
                TASK_POLLED.store(true, Ordering::SeqCst);
                std::future::pending::<()>().await;
            });
            // Park the guard for real: yield until the worker has run the task to
            // its await point (no `time` feature needed in this workspace).
            for _ in 0..1_000 {
                if TASK_POLLED.load(Ordering::SeqCst) {
                    break;
                }
                tokio::task::yield_now().await;
            }
            return Err("simulated backend unavailable".into());
        }
        Ok(())
    }
}

/// The macro preserves the item's name and only requires no arguments and a
/// `()` body, so a non-`main` name gives the generated entry point something a
/// test can actually call.
#[rust_boot_main]
async fn boot() {
    BODY_RAN.store(true, Ordering::SeqCst);
}

#[test]
fn boot_reports_status_without_bypassing_destructors() {
    use std::process::ExitCode;

    // ---- success path: body runs, status 0 -------------------------------
    assert_eq!(
        boot(),
        ExitCode::SUCCESS,
        "a clean boot must report success (and must not exit the harness)"
    );
    assert!(BODY_RAN.load(Ordering::SeqCst), "the annotated body ran");
    assert!(
        !GUARD_DROPPED.load(Ordering::SeqCst),
        "nothing was abandoned on the clean path"
    );

    // ---- failure path: status 1 AND pending destructors ran --------------
    FAIL_START.store(true, Ordering::SeqCst);
    assert_eq!(
        boot(),
        ExitCode::FAILURE,
        "startup failure must still yield exit status 1"
    );
    assert!(
        TASK_POLLED.load(Ordering::SeqCst),
        "fixture broken: the task never reached its await point, so it owned nothing"
    );
    assert!(
        GUARD_DROPPED.load(Ordering::SeqCst),
        "the runtime was abandoned rather than dropped: an outstanding task's \
         destructor (its rollback) never ran — this is the destructor-bypass \
         regression the fix exists to prevent"
    );
}
