//! The injectable request state (LLD-03 §3).
//!
//! axum 0.8 threads a single state type through the `Router`. Handlers access
//! it via `State<AppState>`; `Inject<T>` reads from request extensions
//! hydrated by each controller's generated router (ADR-0011 addendum, §1.1).

use std::sync::Arc;

use rust_boot_core::AppContext;

/// Cloneable axum state handed to every handler. Cheap (one `Arc` clone).
#[derive(Clone)]
pub struct AppState {
    /// The constructed, validated application context (ADR-0014).
    pub ctx: Arc<AppContext>,
}
