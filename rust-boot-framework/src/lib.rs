//! `rust-boot-framework` — umbrella facade crate.
//!
//! The single dependency an application adds for the *feature taxonomy*
//! (starters). Macro path contract (ADR-0007, `rust-boot-core` docs): crates
//! using `#[component]` / `#[config]` / `#[rust_boot_framework::main]` depend on
//! `rust-boot-core` (or this umbrella). Generated `linkme` slice references are
//! redirected through `::rust_boot_core::__private::linkme`, so no direct
//! `linkme` dependency is required.
//!
//! Note what a starter feature does **not** do: it does not re-export the
//! capability crate. `web`, `messaging`, `test`, `data-*` … select which crates
//! are *built* (and which of `rust-boot-autoconfigure`'s conditional modules and
//! `compile_error!` exclusions apply, LLD-02 §1); app code still names the crate
//! it uses (`rust_boot_web::controller`, `rust_boot_test::TestApp`) rather than
//! reaching through the facade. Re-exporting every starter here would put axum,
//! sea-orm and mockall in one namespace and make an app's dependency surface
//! unknowable — the taxonomy is the point, the namespace is not.
//!
//! Design: [`docs/hld/01-architecture-overview.md`],
//! [`docs/hld/02-core-abstractions.md`].

pub use rust_boot_core::{async_trait, ExposeSecret, SecretString};
pub use rust_boot_core::{
    component_descriptors, config_component_descriptors, current_context, run, run_with,
    with_context, AppContext, AuthorizationPolicy, BootTask, ComponentDescriptor, Config,
    ConfigBuilder, ConfigComponentDescriptor, ConfigError, ContextAttributes, ContextBuilder,
    ContextCarrier, ContextError, ContextId, ContextMetadata, ContextPropagator, CorrelationPolicy,
    CorrelationSource, DefaultPropagator, Dependency, Lifecycle, LifecycleError, LifecycleUpcast,
    PropagationPolicy, RequestContext, RequestContextBuilder, SecurityContext, TracingPolicy,
};
pub use rust_boot_macros::{component, config, controller, main, pre_authorize};

/// Re-export so macro-generated paths and user code can reach core through the
/// facade: `rust_boot_framework::core::AppContext`.
pub use rust_boot_core as core;

/// The autoconfigure crate is linked through the facade so its `linkme`
/// slices are part of every built binary (its data-feature mutual
/// exclusion also applies umbrella-wide).
pub use rust_boot_autoconfigure as autoconfigure;

// Link-time anchors: section-based slice entries are only collected from
// object files the linker actually loads. A hidden static referencing each
// module's anchor forces that load; without it, an otherwise-unreferenced
// autoconfigure CGU could silently drop its slice entry (see
// `rust_boot_autoconfigure::http_client_anchor` docs).
#[cfg(feature = "http-client")]
#[doc(hidden)]
pub static AUTOCONFIGURE_HTTP_CLIENT: fn() = rust_boot_autoconfigure::http_client_anchor;

/// Common imports for application code.
///
/// ```ignore
/// use rust_boot_framework::prelude::*;
/// ```
pub mod prelude {
    pub use crate::{
        component, config, current_context, main, pre_authorize, with_context, AppContext,
        BootTask, Config, ConfigBuilder, ConfigError, Lifecycle, LifecycleError, RequestContext,
        SecretString,
    };
    pub use rust_boot_core::async_trait;
}
