//! Canonical sample app (HLD-01 §3).
//!
//! Exercises the bootstrap end to end: `#[component]` registration via linkme,
//! startup graph validation, lifecycle hooks, `#[config]` binding + constructor
//! injection, `#[rust_boot_framework::main]` with graceful Ctrl-C shutdown, and request
//! context propagation via `BootTask` (ADR-0006/0009). Run with:
//!
//! ```sh
//! cargo run -p hello-world
//! # override the bound value (env nesting uses a double underscore):
//! RUST_BOOT_APP__GREETING="Hi from the environment" cargo run -p hello-world
//! ```

use rust_boot_core::{
    component, config, config_component_descriptors, current_context, main, with_context, BootTask,
    Lifecycle, LifecycleError, RequestContext,
};
use std::sync::Arc;

/// Bound from the merged configuration (`app.greeting`) and injected into
/// components as `Arc<AppConfig>` (config components are built first).
#[config(prefix = "app")]
#[derive(Debug, serde::Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub greeting: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig {
            greeting: "Hello from rust-boot!".into(),
        }
    }
}

pub struct Greeter {
    message: String,
}

#[component]
impl Greeter {
    pub fn new(cfg: Arc<AppConfig>) -> Self {
        Greeter {
            message: cfg.greeting.clone(),
        }
    }
}

pub struct AppBanner {
    greeter: Arc<Greeter>,
}

#[component(lifecycle)]
impl AppBanner {
    pub fn new(greeter: Arc<Greeter>) -> Self {
        AppBanner { greeter }
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for AppBanner {
    async fn start(&self) -> Result<(), LifecycleError> {
        println!("[startup] {}", self.greeter.message);
        Ok(())
    }
    async fn stop(&self) -> Result<(), LifecycleError> {
        println!("[shutdown] goodbye from rust-boot");
        Ok(())
    }
}

#[main]
async fn main() {
    // `ctx: Arc<AppContext>` is injected by the macro; config components are
    // already bound and all singletons validated/constructed (ADR-0014).
    let cfg = ctx
        .get::<AppConfig>()
        .expect("AppConfig is registered and bound");
    println!(
        "bound config: app.greeting = {:?} (override: RUST_BOOT_APP__GREETING=…)",
        cfg.greeting
    );

    let greeter = ctx
        .get::<Greeter>()
        .expect("Greeter is registered and wired");
    println!(
        "booted with {} component(s) + {} config struct(s); greeter wired (strong_count={})",
        rust_boot_core::component_descriptors().len(),
        config_component_descriptors().len(),
        Arc::strong_count(&greeter)
    );

    // Request-context propagation demo (ADR-0006/0009): with_context enters
    // the task-local scope; BootTask::spawn carries it into the child task
    // (a raw tokio::spawn would NOT — see the core test suite).
    let request = Arc::new(
        RequestContext::builder()
            .correlation_id("demo-42")
            .attribute("x-tenant-id", "acme")
            .build(),
    );
    let observed = with_context(request, async {
        BootTask::spawn(async {
            current_context().map(|c| {
                (
                    c.correlation_id().to_string(),
                    c.attributes().get("x-tenant-id").unwrap_or("?").to_string(),
                )
            })
        })
        .await
        .expect("child task completes")
    })
    .await;
    println!("child task saw context: {observed:?}");

    println!("press Ctrl-C to shut down gracefully…");
    // The macro races this body against Ctrl-C; when the signal arrives the
    // body is dropped and lifecycle `stop` hooks run in reverse order.
    std::future::pending::<()>().await;
}
