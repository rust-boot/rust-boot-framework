#![deny(unsafe_code)]

//! `rust-boot-core` — the application context, compile-time component registry,
//! lifecycle, and request-context propagation.
//!
//! # Features
//!
//! - **Component registry** — `#[component]` registers constructors into the
//!   [`COMPONENTS`] `linkme` slice, with startup validation for missing,
//!   duplicate, and cyclic dependencies ([`AppContext::build`]), deterministic
//!   topological construction, `TypeId`-based concrete resolution, and
//!   trait-object registration ([`ContextBuilder::register_dyn`] /
//!   [`AppContext::get_dyn`]).
//! - **Externalized configuration** — [`Config`] merges `application.{toml,yml}`,
//!   profile overrides, environment variables (`RUST_BOOT_`), and CLI flags via
//!   `figment`, with `#[config(prefix = "...")]` binding structs into `Arc<T>`.
//! - **Lifecycle & bootstrap** — [`Lifecycle`] hooks with ordered startup,
//!   reverse shutdown, and rollback-on-failure, plus [`run`] / [`run_with`] used
//!   by `#[rust_boot_framework::main]`.
//! - **Request context** — [`RequestContext`], [`SecurityContext`], task-local
//!   scoping ([`with_context`], [`current_context`]), child-task propagation
//!   ([`BootTask`]), and protocol-independent [`ContextPropagator`] /
//!   [`ContextCarrier`] contracts with [`DefaultPropagator`].
//! - **Health & auto-configuration** — [`HEALTH_INDICATORS`] /
//!   [`aggregate_health`] and [`AUTOCONFIGURE_MODULES`].
//!
//! # Macro path contract
//!
//! Generated code from `#[component]` / `#[config]` / `#[rust_boot_framework::main]`
//! routes internal `linkme` paths to `::rust_boot_core::__private::linkme` via
//! `#[linkme(crate = ...)]`, so user crates only need to depend on
//! `rust-boot-core` (or `rust-boot-framework`) without a direct `linkme`
//! dependency.

// lets `#[config]`/`#[component]`-style macro paths (`::rust_boot_core`)
// resolve inside this crate's own test/binary targets
extern crate self as rust_boot_core;

mod app;
mod autoconfigure;
mod error;
mod lifecycle;
mod registry;

pub mod config;
pub mod context;
pub mod health;
pub mod task;

pub use app::{run, run_with};
pub use autoconfigure::{
    autoconfigure_module_descriptors, condition, AutoConfigureFn, AutoConfigureModuleDescriptor,
    AUTOCONFIGURE_MODULES,
};
pub use error::ContextError;
pub use health::{
    aggregate_health, health_indicator_descriptors, ComponentHealth, Health, HealthGroup,
    HealthIndicator, HealthIndicatorBuild, HealthIndicatorDescriptor, HealthStatus,
    HEALTH_INDICATORS,
};
pub use lifecycle::{Lifecycle, LifecycleError};
pub use registry::{
    component_descriptors, AppContext, ComponentDescriptor, ContextBuilder, Dependency,
    LifecycleUpcast, Store, COMPONENTS,
};

// Config layer (HLD-02 §3, LLD-02 §3).
pub use config::{
    config_component_descriptors, Config, ConfigBuilder, ConfigComponentDescriptor, ConfigError,
    CONFIG_COMPONENTS,
};

// Flat re-exports of the context layer (HLD-04 §8 developer API).
pub use context::{
    current_context, with_context, AuthorizationPolicy, ContextAttributes, ContextCarrier,
    ContextConfig, ContextId, ContextMetadata, ContextPropagator, CorrelationPolicy,
    CorrelationSource, DefaultPropagator, PropagationPolicy, RequestContext, RequestContextBuilder,
    SecurityContext, TracingPolicy,
};
pub use task::BootTask;

/// Re-exported so downstream crates can handle credentials without depending
/// on `secrecy` directly (ADR-0013).
pub use secrecy::{ExposeSecret, SecretString};

/// The `#[component]` attribute macro (re-exported from `rust-boot-macros`).
pub use rust_boot_macros::component;
/// The `#[config]` attribute macro (re-exported from `rust-boot-macros`).
pub use rust_boot_macros::config;
/// The `#[rust_boot_framework::main]` attribute macro (re-exported from `rust-boot-macros`).
pub use rust_boot_macros::main;

/// Re-exported so downstream crates can implement [`Lifecycle`] without adding
/// their own `async-trait` dependency: `#[rust_boot_core::async_trait]`.
pub use async_trait::async_trait;

/// Not public API. Referenced by macro-generated code; may change at any time.
#[doc(hidden)]
pub mod __private {
    pub use linkme;
    pub use tokio;
    pub use tracing;
}
