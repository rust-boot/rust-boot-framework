//! Optional per-component lifecycle hooks (HLD-02 §5).
//!
//! Components opt in with `#[component(lifecycle)]` and implement [`Lifecycle`].
//! `AppContext::start` runs hooks in dependency order (deps first);
//! `AppContext::stop` runs them in reverse. `Drop` remains the synchronous
//! fallback for resource cleanup; these hooks are for async setup/teardown
//! (open connections, drain queues, deregister services).

/// Error type returned by lifecycle hooks.
pub type LifecycleError = Box<dyn std::error::Error + Send + Sync>;

/// Async setup/teardown hooks for singleton components.
///
/// Both methods default to no-ops, so implementers override only what they need.
/// Implemented via `async_trait` because the registry stores hooks as
/// `Arc<dyn Lifecycle>` (native async fn in traits is not dyn-compatible).
#[async_trait::async_trait]
pub trait Lifecycle: Send + Sync + 'static {
    /// Called once after the whole graph is constructed, in dependency order.
    async fn start(&self) -> Result<(), LifecycleError> {
        Ok(())
    }

    /// Called during shutdown, in reverse dependency order.
    async fn stop(&self) -> Result<(), LifecycleError> {
        Ok(())
    }
}
