#![deny(unsafe_code)]

//! `rust-boot-secrets` — the secret-management boundary (ADR-0030, HLD-05,
//! LLD-11).
//!
//! The framework owns configuration lifecycle and dependency injection;
//! `secret-vault` (the external crate) owns secret retrieval and secure
//! in-memory storage. Secret values never enter `Config`/Figment: configuration
//! carries [`SecretRef`] locators, and values are fetched asynchronously as
//! [`SecretString`] through [`SecretManager`].
//!
//! # Use
//!
//! ```ignore
//! #[rust_boot_core::config(prefix = "database")]
//! #[derive(serde::Deserialize)]
//! struct DatabaseConfig {
//!     host: String,
//!     password: SecretRef,
//! }
//!
//! #[rust_boot_core::component]
//! impl DatabaseConnectionFactory {
//!     pub fn new(
//!         config: Arc<DatabaseConfig>,
//!         secrets: Arc<dyn SecretManager + Send + Sync>,
//!     ) -> Self { /* store */ }
//!
//!     async fn connect(&self) -> Result<(), SecretError> {
//!         let password = self.secrets.require(&self.config.password).await?;
//!         // use ExposeSecret::expose_secret(&password) only at the driver boundary
//!         Ok(())
//!     }
//! }
//! ```
//!
//! # Configuration
//!
//! ```yaml
//! database:
//!   host: postgres.internal
//!   password:
//!     secret-ref: payment-service/db-password
//!
//! secrets:
//!   provider: env          # env (default) | files | aws | gcp | azure | vault
//!   encryption: none      # none (default) | aead
//!   refresh-interval-secs: 300
//!   refs:
//!     - payment-service/db-password
//! ```
//!
//! Provider SDKs and memory encryption are opt-in Cargo features:
//! `aws`, `gcp`, `azure`, `vault`, `memory-encryption`.

mod config;
mod error;
mod lifecycle;
mod manager;
mod memory;
mod secret;
mod source;

pub use config::{
    AwsSourceConfig, AzureSourceConfig, FilesSourceConfig, GcpSourceConfig, SecretEncryption,
    SecretProvider, SecretsConfig, VaultSourceConfig,
};
pub use error::SecretError;
pub use lifecycle::SecretVaultLifecycle;
pub use manager::{SecretManager, SecretVaultManager};
pub use memory::InMemorySecretManager;
pub use secret::SecretRef;

/// Re-export the existing secret value type (ADR-0013) so consumers need only
/// this crate for the boundary.
pub use rust_boot_core::{ExposeSecret, SecretString};
