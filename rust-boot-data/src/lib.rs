#![deny(unsafe_code)]

//! `rust-boot-data` — the narrow data-access boundary (ADR-0004, 0010) and the
//! shared `TxState` transaction guard (ADR-0015).
//!
//! [`DataAccess`] abstracts **pool acquisition + transactions only** — query
//! building, entity mapping, and query derivation stay inside each integration
//! crate (ADR-0004 §Decision.2). [`TxState`] is the single guard shape every
//! integration hands out: an owned native `Tx` (ADR-0010, no GAT), an
//! `Active → Committed | RolledBack` state machine, `&mut` executor threading,
//! and RAII rollback delegated to the native transaction's own `Drop`
//! (ADR-0002) — the guard never awaits in `Drop`.
//!
//! [`CrudRepo`] is the ORM-agnostic repository seam; [`Migrator`] +
//! [`DataConfig`] cover startup migrations behind the `data.migrate_on_start`
//! flag. Declarative `#[transactional]` macro support is planned (not yet
//! implemented); [`TxState`] is the supported transaction API.

mod data_access;
mod error;
mod migrate;
mod repository;
mod tx;

pub use data_access::DataAccess;
pub use error::MigrationError;
pub use migrate::{DataConfig, MigrationLifecycle, Migrator};
pub use repository::CrudRepo;
pub use tx::{TxState, TxStatus};
