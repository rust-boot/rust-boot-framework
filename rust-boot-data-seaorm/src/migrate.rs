//! Bridge from `sea-orm-migration`'s `MigratorTrait` to the framework
//! [`rust_boot_data::Migrator`] trait (LLD-04 §4).

use std::marker::PhantomData;
use std::sync::Arc;

use async_trait::async_trait;
use rust_boot_data::{MigrationError, Migrator};
use sea_orm::DatabaseConnection;
use sea_orm_migration::MigratorTrait;

/// Runs a SeaORM `MigratorTrait` at startup, gated on
/// `data.migrate_on_start` by
/// [`MigrationLifecycle`](rust_boot_data::MigrationLifecycle).
///
/// `M` is the app's generated `Migrator` type (implements `MigratorTrait`).
/// The migrator borrows the pool — `M::up` installs the `seaql_migrations`
/// tracking table and applies pending migrations itself.
pub struct SeaMigrator<M: MigratorTrait> {
    db: Arc<DatabaseConnection>,
    /// `fn() -> M`, not `M`: the wrapper holds no `M` value, and
    /// `MigratorTrait` is `Send` but not `Sync` — a plain `PhantomData<M>`
    /// would deny the `Sync` bound `Migrator` (and `Arc<dyn Migrator>`)
    /// requires.
    _migrator: PhantomData<fn() -> M>,
}

impl<M: MigratorTrait> SeaMigrator<M> {
    /// Bind to the shared pool.
    pub fn new(db: Arc<DatabaseConnection>) -> Self {
        Self {
            db,
            _migrator: PhantomData,
        }
    }
}

#[async_trait]
impl<M: MigratorTrait + 'static> Migrator for SeaMigrator<M> {
    fn name(&self) -> &'static str {
        "sea-orm"
    }

    async fn migrate(&self) -> Result<(), MigrationError> {
        M::up(self.db.as_ref(), None)
            .await
            .map_err(|e| MigrationError::new("sea-orm", e))
    }
}
