#![forbid(unsafe_code)]

//! `rust-boot-framework` — umbrella facade crate for the `rust-boot` framework.
//!
//! A Spring Boot-inspired application framework for Rust built around
//! compile-time dependency injection (`linkme` + `TypeId`), externalized
//! configuration (`figment`), lifecycle management, and opt-in starter crates.
//!
//! # Quick start
//!
//! Add `rust-boot-framework` with the starter features your application needs
//! (for example, `web`):
//!
//! ```toml
//! [dependencies]
//! rust-boot-framework = { version = "0.1", features = ["web"] }
//! serde = { version = "1", features = ["derive"] }
//! ```
//!
//! Define config structs, components, and HTTP controllers, then boot with
//! `#[rust_boot_framework::main]`:
//!
//! ```ignore
//! use std::sync::Arc;
//! use rust_boot_framework::prelude::*;
//! use rust_boot_web::{controller, AppError, Inject};
//!
//! #[config(prefix = "app")]
//! #[derive(serde::Deserialize, Default)]
//! struct AppConfig {
//!     greeting: String,
//! }
//!
//! struct Greeter(Arc<AppConfig>);
//!
//! #[component]
//! impl Greeter {
//!     pub fn new(cfg: Arc<AppConfig>) -> Self { Self(cfg) }
//!     pub fn hello(&self) -> &str { &self.0.greeting }
//! }
//!
//! struct HelloController;
//!
//! #[controller("/hello")]
//! impl HelloController {
//!     #[get("/world")]
//!     async fn world(greeter: Inject<Greeter>) -> Result<String, AppError> {
//!         Ok(greeter.hello().to_owned())
//!     }
//! }
//!
//! #[rust_boot_framework::main]
//! async fn main() {
//!     let router = rust_boot_web::build_root_router(ctx).expect("valid controllers");
//!     let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await.unwrap();
//!     axum::serve(listener, router).await.unwrap();
//! }
//! ```
//!
//! # Crate layout and starter features
//!
//! `rust-boot-framework` always re-exports core primitives (`rust-boot-core`)
//! and proc-macros (`rust-boot-macros`), and links `rust-boot-autoconfigure`.
//! Optional starters are enabled via Cargo features and imported from their
//! respective crates (e.g. `rust_boot_web`, `rust_boot_data`, `rust_boot_test`)
//! rather than flattened into a single namespace:
//!
//! | Feature | Enables | Documentation |
//! |---|---|---|
//! | `web` | `rust-boot-web` (with `otel`), `rust-boot-security`, `rust-boot-observability` | <https://docs.rs/rust-boot-web> |
//! | `http-client` | `rust-boot-http-client`, `rust-boot-observability`, default `BootHttpClient` autoconfigure | <https://docs.rs/rust-boot-http-client> |
//! | `security` | `rust-boot-security` (extractors, `Authenticator`, `Principal`) | <https://docs.rs/rust-boot-security> |
//! | `security-jwt` | `security` + JWT verification (`JwtAuthenticator`) | <https://docs.rs/rust-boot-security> |
//! | `security-jwt-jwks` | `security-jwt` + HTTP JWKS fetcher (`HttpJwksSource`) | <https://docs.rs/rust-boot-security> |
//! | `observability` | `rust-boot-observability` (tracing, OTel, Prometheus metrics) | <https://docs.rs/rust-boot-observability> |
//! | `data` *(default)* | `rust-boot-data` (`DataAccess`, `TxState`, `CrudRepo`, `Migrator`) | <https://docs.rs/rust-boot-data> |
//! | `actuator` | `rust-boot-actuator` + `observability` (`/health`, `/info`, `/metrics`, `/env`, `/components`) | <https://docs.rs/rust-boot-actuator> |
//! | `messaging` | `rust-boot-messaging` (`MessageHeaders`, `MessageEnvelope`, `LoopbackBus`, `MessageTransport`) | <https://docs.rs/rust-boot-messaging> |
//! | `messaging-kafka` | `rust-boot-messaging/kafka` (Kafka + Confluent via `rdkafka`) | <https://docs.rs/rust-boot-messaging> |
//! | `messaging-confluent-kafka` | `rust-boot-messaging/confluent-kafka` (alias of `kafka`) | <https://docs.rs/rust-boot-messaging> |
//! | `messaging-kafka-schema-registry` | `rust-boot-messaging/kafka-schema-registry` (Confluent Schema Registry helper) | <https://docs.rs/rust-boot-messaging> |
//! | `messaging-rabbitmq` | `rust-boot-messaging/rabbitmq` (AMQP 0-9-1 via `lapin`) | <https://docs.rs/rust-boot-messaging> |
//! | `messaging-amqp` | `rust-boot-messaging/amqp` (AMQP 1.0 via `fe2o3-amqp`) | <https://docs.rs/rust-boot-messaging> |
//! | `messaging-activemq` | `rust-boot-messaging/activemq` (AMQP 1.0 alias) | <https://docs.rs/rust-boot-messaging> |
//! | `messaging-pulsar` | `rust-boot-messaging/pulsar` (Apache Pulsar) | <https://docs.rs/rust-boot-messaging> |
//! | `messaging-ibm-mq` | `rust-boot-messaging/ibm-mq` (IBM MQ via `mqi`) | <https://docs.rs/rust-boot-messaging> |
//! | `cache` | `rust-boot-cache` + cache auto-configuration (in-memory by default) | <https://docs.rs/rust-boot-cache> |
//! | `cache-moka` | `cache` + Moka in-memory provider | <https://docs.rs/rust-boot-cache> |
//! | `cache-redis` | `cache` + Redis provider | <https://docs.rs/rust-boot-cache> |
//! | `cache-valkey` | `cache` + Valkey provider | <https://docs.rs/rust-boot-cache> |
//! | `secrets` | `rust-boot-secrets` + secret auto-configuration (env/files base, `secret-vault` backend) | <https://docs.rs/rust-boot-secrets> |
//! | `secrets-aws` | `secrets` + AWS Secrets Manager source | <https://docs.rs/rust-boot-secrets> |
//! | `secrets-gcp` | `secrets` + Google Secret Manager source | <https://docs.rs/rust-boot-secrets> |
//! | `secrets-azure` | `secrets` + Azure Key Vault source | <https://docs.rs/rust-boot-secrets> |
//! | `secrets-vault` | `secrets` + HashiCorp Vault KV v2 source | <https://docs.rs/rust-boot-secrets> |
//! | `secrets-memory-encryption` | `secrets` + AEAD in-memory encryption | <https://docs.rs/rust-boot-secrets> |
//! | `test` | `rust-boot-test` (`TestApp`, `mockall`, graph pruning) | <https://docs.rs/rust-boot-test> |
//! | `test-web` | `test` + `web` + `rust-boot-test/web` (`TestServer`, `web_slice`) | <https://docs.rs/rust-boot-test> |
//! | `experimental-transactional` | Reserved for future `#[transactional]` macro support (currently a no-op) | — |
//!
//! # Choosing a database adapter
//!
//! `data` (the [`rust-boot-data`](https://docs.rs/rust-boot-data) boundary)
//! is enabled by default. Choose your ORM/driver by adding the adapter crate
//! alongside `rust-boot-framework` in `Cargo.toml`:
//!
//! - **SeaORM (recommended default):** `rust-boot-data-seaorm` (<https://docs.rs/rust-boot-data-seaorm>)
//! - **sqlx:** `rust-boot-data-sqlx` (<https://docs.rs/rust-boot-data-sqlx>)
//!
//! ```toml
//! [dependencies]
//! rust-boot-framework = { version = "0.1", features = ["web"] }
//! rust-boot-data-seaorm = "0.1" # or rust-boot-data-sqlx = "0.1"
//! ```
//!
//! > **Macro feature requirements:** `#[controller]` and `#[pre_authorize]`
//! > are re-exported at the crate root for convenience, and expand to paths in
//! > `rust_boot_web` and `rust_boot_security`. Enable the `web` (or `security`)
//! > feature when using them.
//!
//! # Release builds and LTO
//!
//! Component and controller registration relies on `linkme` linker sections.
//! Aggressive whole-program LTO (`lto = "fat"` or `"full"`) can strip
//! registered descriptors as dead code at link time. Use **thin LTO** in
//! release profiles:
//!
//! ```toml
//! [profile.release]
//! lto = "thin"
//! ```
//!
//! Architecture docs and runnable examples live in the repository:
//! <https://github.com/rust-boot/rust-boot-framework>.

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

// Declarative caching (ADR-0029): only meaningful with the cache starter.
#[cfg(feature = "cache")]
pub use rust_boot_macros::{cache_evict, cache_put, cacheable};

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

#[cfg(feature = "cache")]
#[doc(hidden)]
pub static AUTOCONFIGURE_CACHE: fn() = rust_boot_autoconfigure::cache_anchor;

#[cfg(feature = "secrets")]
#[doc(hidden)]
pub static AUTOCONFIGURE_SECRETS: fn() = rust_boot_autoconfigure::secrets_anchor;

/// Common imports for application code.
///
/// ```ignore
/// use rust_boot_framework::prelude::*;
/// ```
pub mod prelude {
    #[cfg(feature = "cache")]
    pub use crate::{cache_evict, cache_put, cacheable};
    pub use crate::{
        component, config, current_context, main, pre_authorize, with_context, AppContext,
        BootTask, Config, ConfigBuilder, ConfigError, Lifecycle, LifecycleError, RequestContext,
        SecretString,
    };
    pub use rust_boot_core::async_trait;
}
