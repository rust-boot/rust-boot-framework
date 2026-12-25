#![deny(unsafe_code)]

//! `rust-boot-autoconfigure` — compile-time conditional wiring for
//! `rust-boot` starters.
//!
//! Autoconfigure modules register sync-constructible defaults unless the app
//! already supplies its own (`@ConditionalOnMissingBean` analogue via
//! [`rust_boot_core::AutoConfigureModuleDescriptor`], using `TypeId`-based
//! conditions and `&Config`).
//!
//! What is deliberately **not** handled here:
//! - datasource/pool defaults — creation is async while `AppContext::build()`
//!   is sync, so pools are registered via `ContextBuilder::register` in `main()`;
//! - `rust_boot_observability::init()` auto-invocation — a linked crate must
//!   not silently install a process-global tracing subscriber; the app calls
//!   `init()` at its entry point.

#[cfg(feature = "http-client")]
pub mod http_client;
#[cfg(feature = "http-client")]
pub use http_client::{http_client_anchor, HttpConfig};

#[cfg(feature = "cache")]
pub mod cache;
#[cfg(feature = "cache")]
pub use cache::cache_anchor;

#[cfg(feature = "secrets")]
pub mod secrets;
#[cfg(feature = "secrets")]
pub use secrets::secrets_anchor;
