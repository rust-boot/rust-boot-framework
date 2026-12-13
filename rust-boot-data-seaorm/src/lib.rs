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
//! Query-derivation sugar (`#[sea_repository]`, `#[finders]`) stays
//! integration-side by design (ADR-0004 §Decision.4) and lands in Increment
//! 6b — no proc-macros here yet.
//!
//! Design: [`docs/lld/04-rust-boot-data.md`] and
//! [`docs/plans/increment-6a-data.md`] (R1–R4).

mod data_access;
mod migrate;
mod repository;

pub use data_access::{SeaOrm, SeaTx};
pub use migrate::SeaMigrator;
pub use repository::SeaCrudRepo;
