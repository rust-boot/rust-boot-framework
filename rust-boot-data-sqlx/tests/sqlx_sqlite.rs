//! Real-backend contract tests for the sqlx starter on **in-process sqlite**:
//! the `TxState<Sqlx<Sqlite>>` guard over `Transaction<'static, Sqlite>`
//! (ADR-0010's owned-tx premise), commit/rollback/drop semantics, and raw-SQL
//! participating calls through `guard.executor()`.
//!
//! sqlx runs queries through the connection, not the transaction handle, so
//! participating calls borrow the native `Transaction` and reborrow it as
//! `&mut SqliteConnection` (`Executor` is implemented for the mutable
//! connection borrow). Each scope ends the guard borrow before commit.

use rust_boot_data::{TxState, TxStatus};
use rust_boot_data_sqlx::Sqlx;
use sqlx::sqlite::{Sqlite, SqliteConnection, SqlitePoolOptions};
use sqlx::{Pool, Row};

type SqlxTx = TxState<Sqlx<Sqlite>>;

/// Single pooled connection: mirrors SeaORM's sqlite behaviour
/// (`max_connections(1)`), so the in-memory db is shared across operations.
async fn pool() -> Pool<Sqlite> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer TEXT NOT NULL, qty INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool
}

async fn insert(guard: &mut SqlxTx, customer: &str, qty: i64) {
    // Deref-coerce the borrowed native Transaction to a mutable connection.
    let conn: &mut SqliteConnection = guard.executor();
    sqlx::query("INSERT INTO orders (customer, qty) VALUES (?, ?)")
        .bind(customer)
        .bind(qty)
        .execute(&mut *conn)
        .await
        .unwrap();
}

async fn count(pool: &Pool<Sqlite>) -> i64 {
    sqlx::query("SELECT COUNT(*) AS n FROM orders")
        .fetch_one(pool)
        .await
        .unwrap()
        .try_get::<i64, _>("n")
        .unwrap()
}

#[tokio::test]
async fn commit_persists_rows() {
    let p = pool().await;
    let mut tx = SqlxTx::begin(&p).await.unwrap();
    assert_eq!(tx.status(), TxStatus::Active);
    insert(&mut tx, "alice", 3).await; // &mut threading (ADR-0010)
    tx.commit().await.unwrap();
    assert_eq!(count(&p).await, 1);
}

#[tokio::test]
async fn explicit_rollback_discards_rows() {
    let p = pool().await;
    let mut tx = SqlxTx::begin(&p).await.unwrap();
    insert(&mut tx, "bob", 1).await;
    tx.rollback().await.unwrap();
    assert_eq!(count(&p).await, 0);
}

#[tokio::test]
async fn guard_drop_rolls_back_uncommitted_work() {
    let p = pool().await;
    {
        let mut tx = SqlxTx::begin(&p).await.unwrap();
        insert(&mut tx, "carol", 2).await;
        // scope exit: TxState::Drop runs no async; the native
        // sqlx::Transaction::Drop queues the rollback before the pooled
        // connection is reused.
    }
    assert_eq!(count(&p).await, 0);
}

#[tokio::test]
async fn early_error_rolls_back_via_drop() {
    async fn place(p: &Pool<Sqlite>, fail: bool) -> Result<(), sqlx::Error> {
        let mut tx = SqlxTx::begin(p).await?;
        insert(&mut tx, "dave", 5).await;
        if fail {
            return Err(sqlx::Error::RowNotFound);
        }
        tx.commit().await
    }

    let p = pool().await;
    assert!(place(&p, true).await.is_err());
    assert_eq!(count(&p).await, 0);
    place(&p, false).await.unwrap();
    assert_eq!(count(&p).await, 1);
}

#[tokio::test]
async fn typed_rows_are_visible_inside_the_transaction() {
    let p = pool().await;
    let mut tx = SqlxTx::begin(&p).await.unwrap();
    insert(&mut tx, "erin", 7).await;

    // Uncommitted but visible *inside* the tx — proves the query runs on the
    // same connection the guard owns.
    let conn: &mut SqliteConnection = tx.executor();
    let qty: i64 = sqlx::query("SELECT qty FROM orders WHERE customer = ?")
        .bind("erin")
        .fetch_one(&mut *conn)
        .await
        .unwrap()
        .try_get("qty")
        .unwrap();
    assert_eq!(qty, 7);

    tx.commit().await.unwrap();
    assert_eq!(count(&p).await, 1);
}
