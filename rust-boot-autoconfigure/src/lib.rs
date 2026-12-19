//! `rust-boot-autoconfigure` — compile-time conditional wiring for
//! `rust-boot` starters.
//!
//! Two responsibilities, both *compile-time-first*:
//!
//! 1. **Mutual exclusion** of the ORM features: enabling two `data-*`
//!    starters (`data-seaorm`, `data-sqlx`, `data-diesel`) triggers a
//!    `compile_error!` rather than a runtime surprise.
//! 2. **Default components** — autoconfigure modules register
//!    sync-constructible defaults unless the app already supplies its own
//!    (`@ConditionalOnMissingBean` analogue via
//!    [`rust_boot_core::AutoConfigureModuleDescriptor`], using `TypeId`-based
//!    conditions and `&Config`).
//!
//! What is deliberately **not** handled here:
//! - datasource/pool defaults — creation is async while `AppContext::build()`
//!   is sync, so pools are registered via `ContextBuilder::register` in `main()`;
//! - `rust_boot_observability::init()` auto-invocation — a linked crate must
//!   not silently install a process-global tracing subscriber; the app calls
//!   `init()` at its entry point.

#[cfg(all(feature = "data-seaorm", feature = "data-sqlx"))]
compile_error!(
    "data-seaorm and data-sqlx are mutually exclusive — enable exactly one (ADR-0004, ADR-0017)"
);
#[cfg(all(feature = "data-seaorm", feature = "data-diesel"))]
compile_error!(
    "data-seaorm and data-diesel are mutually exclusive — enable exactly one (ADR-0004, ADR-0017)"
);
#[cfg(all(feature = "data-sqlx", feature = "data-diesel"))]
compile_error!(
    "data-sqlx and data-diesel are mutually exclusive — enable exactly one (ADR-0004, ADR-0017)"
);

#[cfg(feature = "http-client")]
pub mod http_client;
#[cfg(feature = "http-client")]
pub use http_client::{http_client_anchor, HttpConfig};
