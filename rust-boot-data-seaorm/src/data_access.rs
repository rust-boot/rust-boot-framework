//! The `DataAccess` marker seam for SeaORM (ADR-0004 default, ADR-0010/0015).

use async_trait::async_trait;
use rust_boot_data::{DataAccess, TxState};
use sea_orm::{Database, DatabaseConnection, DatabaseTransaction, DbErr, TransactionTrait};

/// Marker implementing the framework data boundary over SeaORM.
///
/// `Pool = DatabaseConnection` (Arc-backed, `Clone`) and `Tx =
/// DatabaseTransaction` — an owned `'static` transaction in sea-orm 1.x
/// (verified against 1.1.20: `TransactionTrait::begin(&self) ->
/// Result<DatabaseTransaction, DbErr>`), so ADR-0010's no-GAT contract needs
/// no adaptation.
#[derive(Debug, Clone, Copy)]
pub struct SeaOrm;

/// The shared guard over SeaORM's native transaction.
pub type SeaTx = TxState<SeaOrm>;

impl SeaOrm {
    /// Open a connection pool from a SeaORM URL.
    ///
    /// Tests use `"sqlite::memory:"`; SeaORM's sqlite driver forces
    /// `max_connections(1)`, so an open transaction holds the one physical
    /// connection until commit/rollback — participate in it through
    /// `SeaTx::executor`, never the pool, and the borrow checker agrees with
    /// the runtime (ADR-0010 `&mut` threading).
    pub async fn connect(url: &str) -> Result<DatabaseConnection, DbErr> {
        Database::connect(url).await
    }
}

#[async_trait]
impl DataAccess for SeaOrm {
    type Pool = DatabaseConnection;
    type Tx = DatabaseTransaction;
    type Error = DbErr;

    async fn begin(pool: &DatabaseConnection) -> Result<DatabaseTransaction, DbErr> {
        pool.begin().await
    }

    async fn commit(tx: DatabaseTransaction) -> Result<(), DbErr> {
        tx.commit().await
    }

    async fn rollback(tx: DatabaseTransaction) -> Result<(), DbErr> {
        tx.rollback().await
    }
}
