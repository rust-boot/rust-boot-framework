//! Runs the SeaORM migration at startup when `data.migrate_on_start` is set.

use std::sync::Arc;

use rust_boot_core::{Lifecycle, LifecycleError};
use rust_boot_data::{DataConfig, Migrator as DataMigrator};
use rust_boot_framework::component;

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
        self.inner.start().await
    }
}

pub(crate) fn pin() {}
