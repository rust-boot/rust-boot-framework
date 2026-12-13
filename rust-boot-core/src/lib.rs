//! `rust-boot-core` — the application context, compile-time component registry,
//! lifecycle, and request-context propagation.
//!
//! Binding decisions: ADR-0001 (compile-time), ADR-0003 (compile-time DI),
//! ADR-0006 (RequestContext/ContextCarrier), ADR-0007 (`linkme`),
//! ADR-0008 (`TypeId` store), ADR-0009 (`BootTask`),
//! ADR-0012 (correlation source + propagation defaults), ADR-0013 (`secrecy`),
//! ADR-0014 (two-tier validation), ADR-0016 (HTTP-independent core),
//! ADR-0019 (trait-object DI seam).
//!
//! Design: [`docs/lld/01-rust-boot-core.md`].
//!
//! # Status
//!
//! Implemented: component registry (`#[component]` → `COMPONENTS` linkme slice),
//! startup graph validation (duplicate/missing/cycle, ADR-0014), deterministic
//! topological construction, TypeId-only dependency resolution (Option 3) plus
//! the ADR-0019 trait-object DI seam (`ContextBuilder::register_dyn` /
//! `AppContext::get_dyn`), [`Lifecycle`]
//! hooks with ordered start / reverse stop and rollback-on-failure, the [`run`]
//! bootstrap used by `#[rust_boot_framework::main]`, and the request-context layer:
//! [`RequestContext`]/[`SecurityContext`], task-local scope ([`with_context`]),
//! [`BootTask`] child-task propagation, and the protocol-independent
//! [`ContextPropagator`]/[`ContextCarrier`] contracts with [`DefaultPropagator`].
//!
//! Planned modules (per LLD): none — core is complete through Increment 4.
//!
//! # Macro path contract
//!
//! Generated code from `#[component]` / `#[config]` / `#[rust_boot_framework::main]`
//! routes internal `linkme` paths to `::rust_boot_core::__private::linkme` via
//! `#[linkme(crate = ...)]`, so user crates only need to depend on
//! `rust-boot-core` (or the `rust-boot-framework` umbrella) without a direct `linkme`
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
