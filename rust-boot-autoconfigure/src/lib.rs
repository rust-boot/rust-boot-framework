//! `rust-boot-autoconfigure` — the compile-time conditional wiring of the
//! starters (LLD-02, ADR-0001).
//!
//! Two responsibilities, both *compile-time-first*:
//!
//! 1. **Mutual exclusion** of the ORM features (ADR-0004 §Decision.4,
//!    ADR-0017): enabling two `data-*` starters is a `compile_error!`, not
//!    a runtime surprise. The check lives here because this crate is the
//!    home of starter wiring — apps using it get the guarantee for free.
//! 2. **Default components** — autoconfigure modules register
//!    sync-constructible beans unless the app already supplies its own
//!    (`@ConditionalOnMissingBean` analogue via core's
//!    [`rust_boot_core::AutoConfigureModuleDescriptor`], whose conditions are TypeId-based
//!    per the ADR-0008 amendment, and whose `register` receives `&Config`
//!    — LLD-02 amendments R1/R2 of increment 11).
//!
//! What is deliberately **not** here:
//! - datasource/pool defaults — creation is async while `build()` is sync;
//!   pools stay `ContextBuilder::register` in `main()` (plan R5, a
//!   documented split);
//! - `observability::init()` auto-invocation — a linked crate must not
//!   install the process-global tracing subscriber behind the app's back;
//!   the app calls `init` at its own entry point;
//! - a `#[auto_configure]` proc-macro — registration is a five-line const
//!   static; the macro is deferred with the other 6b proc-macro work.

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
