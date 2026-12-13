//! Application entry point: build → start → run → stop.
//!
//! This is the bootstrap flow from HLD-02 §1. `#[rust_boot_framework::main]` (in
//! `rust-boot-macros`) expands to a call to [`run`].

use std::future::Future;
use std::sync::Arc;

use crate::error::ContextError;
use crate::registry::{AppContext, ContextBuilder};

/// Build the application context with process-default configuration
/// ([`crate::Config::load`]), start lifecycle hooks, run `body` racing a Ctrl-C
/// shutdown signal, then stop hooks in reverse order.
///
/// Use [`run_with`] when the application needs an explicit [`ContextBuilder`]
/// (custom config directory, profile, programmatic sources).
pub async fn run<F, Fut>(body: F) -> Result<(), ContextError>
where
    F: FnOnce(Arc<AppContext>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    run_with(AppContext::builder(), body).await
}

/// [`run`] with an explicit context builder (config overrides, future
/// autoconfigure-module registration).
pub async fn run_with<F, Fut>(builder: ContextBuilder, body: F) -> Result<(), ContextError>
where
    F: FnOnce(Arc<AppContext>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let ctx = Arc::new(builder.build()?);
    ctx.start().await?;

    tokio::select! {
        _ = body(Arc::clone(&ctx)) => {}
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("rust-boot: shutdown signal received");
        }
    }

    ctx.stop().await?;
    Ok(())
}
