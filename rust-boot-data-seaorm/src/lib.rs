#![forbid(unsafe_code)]

//! `rust-boot-data-seaorm` — SeaORM integration (default data stack,
//! ADR-0004/0017).
//!
//! Implements the [`rust_boot_data::DataAccess`] boundary over SeaORM's
//! owned, `'static` [`sea_orm::DatabaseTransaction`] (ADR-0010) and exposes
//! the shared [`TxState`](rust_boot_data::TxState) guard as `SeaTx`. Also
//! ships the generic `SeaCrudRepo<E>` over the ORM-agnostic
//! [`CrudRepo`](rust_boot_data::CrudRepo) seam and `SeaMigrator<M>` bridging
//! `sea-orm-migration`'s `MigratorTrait` to the framework
//! [`Migrator`](rust_boot_data::Migrator) trait.
//!
//! Query-derivation macros (`#[sea_repository]`, `#[finders]`) are planned for
//! a future release — use [`SeaCrudRepo`] or SeaORM queries directly over
//! [`SeaTx::executor`](rust_boot_data::TxState::executor).

mod data_access;
mod migrate;
mod repository;

pub use data_access::{SeaOrm, SeaTx};
pub use migrate::SeaMigrator;
pub use repository::SeaCrudRepo;
