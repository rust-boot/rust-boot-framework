#![forbid(unsafe_code)]

//! `rust-boot-data-sqlx` — sqlx integration (ADR-0017 starter parity).
//!
//! Full parity over the owned-`Tx` boundary (ADR-0010): `Sqlx<DB>` implements
//! [`DataAccess`](rust_boot_data::DataAccess) generically over any
//! [`sqlx::Database`], with `Tx = sqlx::Transaction<'static, DB>` — an owned
//! transaction that keeps its checked-out connection until
//! commit/rollback/drop — handed to the shared
//! [`TxState`](rust_boot_data::TxState) guard.
//!
//! Raw/typed SQL repositories are user-written on top of `tx.executor()`
//! (sqlx's `query!` macros stay behind sqlx rather than a rust-boot
//! abstraction).

mod data_access;

pub use data_access::Sqlx;
