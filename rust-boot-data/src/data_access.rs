//! The narrow data-access boundary (ADR-0004, ADR-0010).

use async_trait::async_trait;

/// Pool acquisition + transaction lifecycle for one persistence stack.
///
/// The boundary deliberately abstracts **only** these operations — no query
/// methods, no executor trait, no GAT (ADR-0010): consumers thread
/// `&mut TxState`'s [`TxState::executor`](crate::TxState::executor) into the
/// integration crate's native query API.
///
/// `commit`/`rollback` are associated functions on the integration's **local
/// marker type** (`SeaOrm`, `Sqlx<DB>`, …) — the seam ADR-0015 asked to pin.
/// Implementing them here (rather than as inherent methods on the foreign
/// native `Tx`) sidesteps the orphan rule: the starter crate implements this
/// crate's trait for its own marker struct, and the bodies call the native
/// methods.
///
/// [`crate::TxState<D>`] is built on top of this trait and is the type
/// applications actually handle.
#[async_trait]
pub trait DataAccess: Send + Sync + 'static {
    /// The stack's pool/connection-handle type (cheaply clonable).
    type Pool: Clone + Send + Sync + 'static;

    /// The stack's **owned** native transaction type — no lifetime parameter
    /// (ADR-0010: `pool.begin()` returns a `'static` tx that owns its checked
    /// out connection).
    type Tx: Send + 'static;

    /// The stack's native error type, named by the integration — deliberately
    /// not a lossy framework wrapper (ADR-0010).
    type Error: std::error::Error + Send + Sync + 'static;

    /// Begin a transaction on `pool`, returning the native owned `Tx`.
    async fn begin(pool: &Self::Pool) -> Result<Self::Tx, Self::Error>;

    /// Commit a native `Tx` (consumes it).
    async fn commit(tx: Self::Tx) -> Result<(), Self::Error>;

    /// Roll a native `Tx` back (consumes it).
    async fn rollback(tx: Self::Tx) -> Result<(), Self::Error>;
}
