#![deny(unsafe_code)]

//! `rust-boot-web` — the HTTP server layer built on `axum` and `tower`.
//!
//! # Capabilities
//!
//! - **Controllers & routing** — `#[controller]` registers routes into the
//!   [`CONTROLLERS`] `linkme` slice, assembled via [`build_root_router`] (or
//!   [`build_root_router_selecting`] for sliced tests).
//! - **Dependency injection & validation** — [`Inject<T>`] resolves concrete
//!   components and `dyn Trait + Send + Sync` objects from [`AppState`]
//!   (validated at startup by [`validate_controllers`]); [`Validated`] validates
//!   deserialized payloads via `validator` and returns structured `400` errors.
//! - **Error normalization** — [`AppError`] and [`ProblemLayer`] ensure error
//!   responses (including `axum` extractor rejections and [`not_found_fallback`])
//!   render as RFC 7807 `application/problem+json` ([`ProblemDetail`]).
//! - **Request context & observability** — [`ContextLayer`] extracts inbound
//!   correlation/trace headers into [`rust_boot_core::RequestContext`]. Enabling
//!   the `otel` feature attaches request spans and trace-id bridging via
//!   `rust-boot-observability`.

mod carrier;
mod context_layer;
mod cors;
mod error;
mod extract;
mod hardening;
mod problem;
mod router;
mod security_headers;
mod state;
mod timeout;

pub use context_layer::{ContextLayer, ContextService};
pub use cors::{CorsConfig, CONFIG_PREFIX as CORS_CONFIG_PREFIX};
pub use error::{not_found_fallback, AppError, FieldError, ProblemDetail, WebError, PROBLEM_JSON};
pub use extract::{Inject, Validated};
pub use hardening::harden_router;
pub use problem::{
    ProblemLayer, ProblemService, INTERNAL_KIND, MAX_NORMALIZE_BYTES, REJECTED_KIND,
};
pub use router::{
    assemble_router, assemble_router_selecting, build_root_router, build_root_router_selecting,
    controller_names, selected_controllers, sorted_controllers, validate_controllers,
    ControllerDescriptor, Injection, RouterBuildFn, CONTROLLERS,
};
pub use security_headers::{
    FrameOptions, HstsConfig, SecurityHeadersConfig, SecurityHeadersLayer, SecurityHeadersService,
    CONFIG_PREFIX as SECURITY_HEADERS_CONFIG_PREFIX, DEFAULT_CSP, DEFAULT_HSTS_MAX_AGE_SECS,
};
pub use state::AppState;
pub use timeout::{
    RequestTimeoutLayer, RequestTimeoutService, ServerConfig, CONFIG_PREFIX as SERVER_CONFIG_PREFIX,
};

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
