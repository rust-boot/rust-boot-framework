//! The app-side lifecycle wrapper that runs migrations at startup.

use std::sync::Arc;

use rust_boot_core::{Lifecycle, LifecycleError};
use rust_boot_data::{DataConfig, Migrator as DataMigrator};
use rust_boot_framework::component;

/// Wrapper that runs the registered `Migrator` trait object at startup when
/// `data.migrate_on_start` is set (rust-boot-data's `MigrationLifecycle`
/// covers the flag logic; this is the app-side `#[component(lifecycle)]`
/// registration 6a requires, since lifecycle components still come from the
/// linkme slice — the autoconfigure machinery shipped in Increment 11, but
/// this wrapper stays app-registered: its migrator depends on the
/// async-created pool, which cannot be defaulted (plan R5 split).
pub struct DbBootstrap {
    inner: rust_boot_data::MigrationLifecycle<dyn DataMigrator + Send + Sync>,
}

#[component(lifecycle)]
impl DbBootstrap {
    #[allow(clippy::new_without_default)]
    pub fn new(migrator: Arc<dyn DataMigrator + Send + Sync>, cfg: Arc<DataConfig>) -> Self {
        Self {
            inner: rust_boot_data::MigrationLifecycle::new(migrator, &cfg),
        }
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for DbBootstrap {
    async fn start(&self) -> Result<(), LifecycleError> {
        // MigrationLifecycle is generic over M: Migrator; the dyn seam needs
        // its own path, so delegate through the stored trait object.
        self.inner.start().await
    }
}

/// CGU anchor — see [`crate::pin_registrations`].
pub(crate) fn pin() {}
