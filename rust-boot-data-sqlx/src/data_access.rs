//! The `DataAccess` marker seam for sqlx (ADR-0010/0015).

use std::marker::PhantomData;

use async_trait::async_trait;
use rust_boot_data::DataAccess;
use sqlx::{Pool, Transaction};

/// Marker implementing the framework data boundary over sqlx, generic over
/// the database backend (`Postgres`, `Sqlite`, …).
///
/// `pool.begin()` returns an owned `Transaction<'static, DB>` (it owns the
/// checked-out `PoolConnection`) — the exact shape ADR-0010 predicted, so no
/// lifetime appears in the associated `Tx` and no GAT is needed.
///
/// `PhantomData<fn() -> DB>` because `sqlx::Database` is `Send` but not
/// `Sync`: a plain `PhantomData<DB>` would deny the marker `Sync`, which
/// `DataAccess` requires even though the marker stores no `DB` value.
pub struct Sqlx<DB: sqlx::Database>(PhantomData<fn() -> DB>);

#[async_trait]
impl<DB: sqlx::Database> DataAccess for Sqlx<DB> {
    type Pool = Pool<DB>;
    type Tx = Transaction<'static, DB>;
    type Error = sqlx::Error;

    async fn begin(pool: &Self::Pool) -> Result<Self::Tx, Self::Error> {
        pool.begin().await
    }

    async fn commit(tx: Self::Tx) -> Result<(), Self::Error> {
        tx.commit().await
    }

    async fn rollback(tx: Self::Tx) -> Result<(), Self::Error> {
        tx.rollback().await
    }
}
