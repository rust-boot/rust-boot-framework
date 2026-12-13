//! Lifecycle ordering (HLD-02 §5): start in dependency order, stop in reverse —
//! both via explicit `start`/`stop` and via the `run` bootstrap.
#![allow(clippy::new_without_default)] // Fixtures: `new()` exists for the macro/lifecycle harness, not as a user-facing default.

use rust_boot_core::{run, AppContext, Lifecycle, LifecycleError};
use rust_boot_macros::component;
use std::sync::{Arc, Mutex};

static EVENTS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

fn record(event: &'static str) {
    EVENTS.lock().unwrap().push(event);
}

pub struct Db;

#[component(lifecycle)]
impl Db {
    pub fn new() -> Self {
        Db
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for Db {
    async fn start(&self) -> Result<(), LifecycleError> {
        record("start:Db");
        Ok(())
    }
    async fn stop(&self) -> Result<(), LifecycleError> {
        record("stop:Db");
        Ok(())
    }
}

pub struct Api {
    #[allow(dead_code)]
    db: Arc<Db>,
}

#[component(lifecycle)]
impl Api {
    pub fn new(db: Arc<Db>) -> Self {
        Api { db }
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for Api {
    async fn start(&self) -> Result<(), LifecycleError> {
        record("start:Api");
        Ok(())
    }
    async fn stop(&self) -> Result<(), LifecycleError> {
        record("stop:Api");
        Ok(())
    }
}

/// Plain component without lifecycle hooks — must not appear in hook order.
pub struct Plain;

#[component]
impl Plain {
    pub fn new() -> Self {
        Plain
    }
}

#[test]
fn start_in_dep_order_stop_in_reverse() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let ctx = AppContext::build().expect("context builds");
        ctx.start().await.expect("start");
        ctx.stop().await.expect("stop");
    });

    // topological: Db before Api (Api depends on Db); stop reversed
    assert_eq!(
        *EVENTS.lock().unwrap(),
        vec!["start:Db", "start:Api", "stop:Api", "stop:Db"]
    );
    EVENTS.lock().unwrap().clear();

    // same contract through the run() bootstrap used by #[rust_boot_framework::main]
    rt.block_on(async {
        run(|ctx| async move {
            assert!(ctx.get::<Db>().is_some());
            assert!(ctx.get::<Plain>().is_some());
            record("body");
        })
        .await
        .expect("run");
    });

    assert_eq!(
        *EVENTS.lock().unwrap(),
        vec!["start:Db", "start:Api", "body", "stop:Api", "stop:Db"]
    );
}
