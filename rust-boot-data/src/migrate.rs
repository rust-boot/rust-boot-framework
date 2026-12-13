//! Startup migrations behind a config flag (LLD-04 §4) and their lifecycle
//! wiring (Increment 6a plan R4).

use std::sync::Arc;

use async_trait::async_trait;
use rust_boot_core::{Lifecycle, LifecycleError};

use crate::error::MigrationError;

/// Runs pending schema migrations for one persistence stack.
///
/// Implementations live in the integration crates (SeaORM `MigratorTrait::up`,
/// sqlx `Migrator::new(path)` — the runtime variant, not the compile-time
/// `sqlx::migrate!` macro, to keep build-script coupling out of the
/// workspace). [`MigrationLifecycle`] invokes them at startup, gated on
/// [`DataConfig::migrate_on_start`] — off by default so tests never migrate
/// implicitly (LLD-04 §4).
#[async_trait]
pub trait Migrator: Send + Sync + 'static {
    /// Diagnostic name (e.g. `"seaorm"`, `"sqlx"`) for logs and errors.
    fn name(&self) -> &'static str;

    /// Apply all pending migrations.
    async fn migrate(&self) -> Result<(), MigrationError>;
}

/// The `data.*` config subtree (LLD-04 §4).
///
/// Registered as a config component by the `#[config]` descriptor: apps that
/// link `rust-boot-data` always get a `DataConfig`, and an absent `data`
/// prefix deserializes to the all-default (migrations off) — never an error.
#[rust_boot_core::config(prefix = "data", strict)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct DataConfig {
    /// Run pending migrations during `Lifecycle::start` (default `false`;
    /// tests keep it off).
    pub migrate_on_start: bool,
}

/// A [`Lifecycle`] hook that runs a [`Migrator`] at startup when
/// [`DataConfig::migrate_on_start`] is set. `M` may be a trait object
/// (`dyn Migrator + Send + Sync`) supplied via the ADR-0019 `register_dyn`
/// seam, or a concrete starter migrator (e.g. `SeaMigrator<M>`).
///
/// Placement deviation from LLD-04 §4 ("between `assemble()` and
/// `Lifecycle::start()`"), recorded in the Increment 6a plan R4: the core
/// context exposes no interstitial hook, so migrations run *inside*
/// `ctx.start()` as a lifecycle component — still strictly before the app
/// body serves traffic. The autoconfigure machinery shipped in Increment
/// 11, but a default migration runner cannot be auto-registered: its
/// migrator wraps the async-created pool, which stays
/// `ContextBuilder::register` in `main()` (plan R5 split) — apps wire
/// this wrapper explicitly (see web-demo's `DbBootstrap`).
pub struct MigrationLifecycle<M: Migrator + ?Sized> {
    migrator: Arc<M>,
    enabled: bool,
}

impl<M: Migrator + ?Sized> MigrationLifecycle<M> {
    /// Gate the run on a bound [`DataConfig`].
    pub fn new(migrator: Arc<M>, config: &DataConfig) -> Self {
        Self {
            migrator,
            enabled: config.migrate_on_start,
        }
    }

    /// Gate the run on an explicit flag (tests, manual bootstrap).
    pub fn with_flag(migrator: Arc<M>, enabled: bool) -> Self {
        Self { migrator, enabled }
    }
}

#[async_trait]
impl<M: Migrator + ?Sized> Lifecycle for MigrationLifecycle<M> {
    async fn start(&self) -> Result<(), LifecycleError> {
        if !self.enabled {
            tracing::debug!(
                migrator = self.migrator.name(),
                "data.migrate_on_start is false — skipping startup migrations"
            );
            return Ok(());
        }
        tracing::info!(
            migrator = self.migrator.name(),
            "running startup migrations"
        );
        self.migrator.migrate().await?;
        Ok(())
    }
}
