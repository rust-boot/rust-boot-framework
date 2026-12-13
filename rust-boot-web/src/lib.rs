//! `rust-boot-web` — the web layer (axum + tower), server-only (ADR-0005).
//!
//! `#[controller]` → axum `Router`; `Inject<T>`/`Inject<dyn Trait>` DI extractor
//! (ADR-0011 + ADR-0019); `ContextLayer` for incoming header extraction
//! (ADR-0006 §4); `AppError` → RFC 7807 `ProblemDetail` (HLD-03 §2.1).
//!
//! Design: [`docs/lld/03-rust-boot-web.md`]. Reconciliation with the TypeId-only
//! DI + ADR-0019 seams is recorded in the ADR-0011 addendum
//! (`docs/decisions/0011-handler-di-inject.md`).
//!
//! # Increment status
//!
//! Increment 5 (minimal web substrate) — **in progress**.
//! - **Done (step 2):** `router` (CONTROLLERS slice, `ControllerDescriptor`,
//!   `Injection` presence probes, `assemble_router`, `validate_controllers`,
//!   `build_root_router`), `state` (`AppState`), `error` (`WebError`).
//! - **Done (step 3):** `error` request types — `AppError`, `ProblemDetail`,
//!   `FieldError`, `IntoResponse` (`application/problem+json`, sanitized 5xx),
//!   `not_found_fallback`.
//! - **Done (step 4):** `extract` — `Inject<T: ?Sized>` (one impl serves both
//!   concrete and `dyn Trait`, the ADR-0019 seam) and `Validated<Json<T>>`
//!   (`validator` boundary errors become a typed 400 `ProblemDetail`).
//! - **Done (step 5):** `carrier` (`HeaderMapCarrier: ContextCarrier`) +
//!   `context_layer` (correlation-only `ContextLayer`, async `with_context`,
//!   echo); `build_root_router` now layers `ContextLayer` and installs the
//!   `not_found_fallback`.
//! - **Pending:** `#[controller]` macro (step 6).
//! - **Deferred (other increments):** `AuthLayer` (increment 9), OTel span
//!   `.instrument()`/`TraceLayer` correlation (increment 8).

mod carrier;
mod context_layer;
mod error;
mod extract;
mod problem;
mod router;
mod state;

pub use context_layer::{ContextLayer, ContextService};
pub use error::{not_found_fallback, AppError, FieldError, ProblemDetail, WebError, PROBLEM_JSON};
pub use extract::{Inject, Validated};
pub use problem::{
    ProblemLayer, ProblemService, INTERNAL_KIND, MAX_NORMALIZE_BYTES, REJECTED_KIND,
};
pub use router::{
    assemble_router, assemble_router_selecting, build_root_router, build_root_router_selecting,
    controller_names, selected_controllers, sorted_controllers, validate_controllers,
    ControllerDescriptor, Injection, RouterBuildFn, CONTROLLERS,
};
pub use state::AppState;

/// The `#[controller]` attribute macro (from `rust-boot-macros`), re-exported so
/// app crates that depend only on `rust-boot-web` (or the umbrella `web`
/// feature) can use it directly.
pub use rust_boot_macros::controller;

/// Convenience re-exports for application code (`use rust_boot_web::prelude::*;`).
pub mod prelude {
    pub use crate::{
        build_root_router, AppError, AppState, ControllerDescriptor, FieldError, Inject,
        ProblemDetail, Validated, WebError,
    };
    pub use rust_boot_macros::controller;
}

/// Not public API. Referenced by macro-generated code from `#[controller]`;
/// may change at any time. Mirrors `rust_boot_core::__private` (ADR-0007):
/// routing `linkme` and `axum` paths so app crates need only `rust-boot-web`
/// (or the `rust-boot-framework` umbrella `web` feature).
#[doc(hidden)]
pub mod __private {
    pub use axum;
    pub use linkme;
}
