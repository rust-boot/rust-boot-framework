//! Startup fail-fast (ADR-0011 §Decision.3): a `#[controller]` that injects a
//! component which is **not** registered must produce a named `WebError` from
//! `build_root_router`/`validate_controllers` — before the hydration
//! `.expect(...)` inside the generated router could ever run. This is the whole
//! point: a wiring gap is a loud startup error, not a request-time panic.

use std::sync::Arc;

use rust_boot_core::{component, AppContext, Config};
use rust_boot_web::{build_root_router, controller, Inject, WebError};

/// Registered, wired service.
pub struct Wired;

#[component]
impl Wired {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Wired
    }
}

/// Deliberately **not** registered as a `#[component]`.
pub struct Orphan;

pub struct GoodController;

#[controller("/good")]
impl GoodController {
    #[get("/x")]
    async fn ok(_svc: Inject<Wired>) -> &'static str {
        "ok"
    }
}

pub struct BadController;

#[controller("/bad")]
impl BadController {
    #[get("/x")]
    async fn bad(_svc: Inject<Orphan>) -> &'static str {
        "never reached"
    }
}

fn isolated_config() -> Config {
    Config::builder()
        .no_process_env()
        .no_process_args()
        .build()
        .unwrap()
}

#[test]
fn unregistered_injection_fails_fast_at_startup() {
    let ctx = Arc::new(
        AppContext::builder()
            .config(isolated_config())
            .build()
            .expect("context builds"),
    );

    // Both controllers are in this crate's CONTROLLERS slice; "BadController"
    // injects `Orphan`, which is not a registered component.
    let err = build_root_router(ctx).expect_err("must fail on unregistered edge");
    #[allow(unreachable_patterns)] // WebError has one variant today; keep the guard future-proof
    match &err {
        WebError::UnregisteredInjection {
            controller,
            component,
        } => {
            assert_eq!(*controller, "BadController");
            assert!(
                component.ends_with("Orphan"),
                "diagnostic should name the missing component, got {component}"
            );
        }
        other => panic!("expected UnregisteredInjection, got {other:?}"),
    }
}
