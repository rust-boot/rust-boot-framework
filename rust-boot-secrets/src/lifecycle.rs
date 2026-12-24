//! Lifecycle glue for the secret manager (ADR-0030 §4, LLD-11 §2.5).
//!
//! `AppContext::build()` is synchronous, so secrets are not fetched while
//! components are constructed. This `#[component(lifecycle)]` warms the
//! vault up when the application starts and owns the periodic refresher.

use std::sync::Arc;

use rust_boot_core::{Lifecycle, LifecycleError};

use crate::manager::SecretManager;

/// Runs the manager's eager warm-up and background refresh hooks during
/// `AppContext::start`, and stops the refresher during `AppContext::stop`.
///
/// Registered automatically through `#[component(lifecycle)]` when
/// `rust-boot-secrets` is linked. It depends on
/// `Arc<dyn SecretManager + Send + Sync>`, supplied by
/// `rust-boot-autoconfigure`'s `secrets` module or by the application.
pub struct SecretVaultLifecycle {
    secrets: Arc<dyn SecretManager + Send + Sync>,
}

#[rust_boot_core::component(lifecycle)]
impl SecretVaultLifecycle {
    /// Build from the DI-registered secret manager.
    pub fn new(secrets: Arc<dyn SecretManager + Send + Sync>) -> Self {
        Self { secrets }
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for SecretVaultLifecycle {
    async fn start(&self) -> Result<(), LifecycleError> {
        self.secrets
            .warm_up()
            .await
            .map_err(|e| Box::new(e) as LifecycleError)?;
        self.secrets
            .start_auto_refresh()
            .await
            .map_err(|e| Box::new(e) as LifecycleError)?;
        Ok(())
    }

    async fn stop(&self) -> Result<(), LifecycleError> {
        self.secrets.stop_auto_refresh().await;
        Ok(())
    }
}
