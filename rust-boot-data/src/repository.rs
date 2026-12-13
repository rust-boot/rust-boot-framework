//! The ORM-agnostic repository seam (LLD-04 §3, HLD-03 §3.2).

use async_trait::async_trait;

/// Minimal CRUD contract for one entity type — the Spring
/// `JpaRepository<E, I>` analogue *as a trait to implement* (or mock).
///
/// Query building and query derivation are deliberately absent: they are
/// ORM-specific and live inside each integration crate (ADR-0004
/// §Decision.4). SeaORM-side sugar (`#[sea_repository]`, `#[finders]`) layers
/// on top of this shape.
///
/// Services depend on `Arc<dyn CrudRepo<E, Id = I, Error = E2>>` (resolved via
/// the ADR-0019 `register_dyn`/`get_dyn` seam) so tests can substitute
/// `mockall` mocks without a database.
///
/// Note: `E: Send + Sync + 'static` is a tightening of LLD-04's sketch —
/// required so every `async_trait` future stays `Send` across `&E`/`E`
/// boundaries.
#[async_trait]
pub trait CrudRepo<E>: Send + Sync + 'static
where
    E: Send + Sync + 'static,
{
    /// Entity identifier (passed by value).
    ///
    /// LLD-04 pinned `Copy`; reconciled to `Clone` in Increment 6a: SeaORM's
    /// `PrimaryKeyTrait::ValueType` carries no `Copy` bound, so `Copy` made
    /// generic repositories over `String`/`Uuid` keys impossible. `Clone`
    /// keeps every practical key type usable (`i32`, `String`, `Uuid`).
    type Id: Clone + Send + Sync + 'static;

    /// The repository's error type — typically the stack's native error.
    type Error: std::error::Error + Send + Sync + 'static;

    /// Insert `entity`, returning the persisted model (generated ids filled).
    async fn create(&self, entity: &E) -> Result<E, Self::Error>;

    /// Fetch by id; `None` when absent.
    async fn find_by_id(&self, id: Self::Id) -> Result<Option<E>, Self::Error>;

    /// Full-row update by primary key, returning the updated model.
    async fn update(&self, entity: &E) -> Result<E, Self::Error>;

    /// Delete by id; Ok even when the row was absent is backend-defined
    /// (integrations document their choice).
    async fn delete(&self, id: Self::Id) -> Result<(), Self::Error>;

    /// Ordered page of entities (`limit`/`offset` — no pagination wrapper).
    async fn list(&self, limit: u64, offset: u64) -> Result<Vec<E>, Self::Error>;
}
