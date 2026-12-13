//! A failing `start` hook rolls back already-started components (reverse order)
//! and surfaces a named error.
#![allow(clippy::new_without_default)] // Fixture: `new()` is the constructor the lifecycle test drives.

use rust_boot_core::{AppContext, ContextError, Lifecycle, LifecycleError};
use rust_boot_macros::component;
use std::sync::{Arc, Mutex};

static EVENTS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

fn record(event: &'static str) {
    EVENTS.lock().unwrap().push(event);
}

pub struct Base;

#[component(lifecycle)]
impl Base {
    pub fn new() -> Self {
        Base
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for Base {
    async fn start(&self) -> Result<(), LifecycleError> {
        record("start:Base");
        Ok(())
    }
    async fn stop(&self) -> Result<(), LifecycleError> {
        record("stop:Base");
        Ok(())
    }
}

pub struct Fails {
    #[allow(dead_code)]
    base: Arc<Base>,
}

#[component(lifecycle)]
impl Fails {
    pub fn new(base: Arc<Base>) -> Self {
        Fails { base }
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for Fails {
    async fn start(&self) -> Result<(), LifecycleError> {
        record("start:Fails");
        Err("boom".into())
    }
    async fn stop(&self) -> Result<(), LifecycleError> {
        record("stop:Fails"); // must never run: start failed
        Ok(())
    }
}

#[test]
fn failed_start_rolls_back_in_reverse() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let err = rt
        .block_on(async {
            let ctx = AppContext::build().expect("graph itself is valid");
            ctx.start().await.unwrap_err()
        })
        .to_string();

    // Base started, Fails failed → Base is stopped again; Fails::stop never runs
    assert_eq!(
        *EVENTS.lock().unwrap(),
        vec!["start:Base", "start:Fails", "stop:Base"]
    );
    assert!(err.contains("Fails"), "error was: {err}");
    assert!(err.contains("boom"), "error was: {err}");

    // and it is the StartFailed variant
    rt.block_on(async {
        let ctx = AppContext::build().unwrap();
        assert!(matches!(
            ctx.start().await,
            Err(ContextError::StartFailed { .. })
        ));
    });
}
