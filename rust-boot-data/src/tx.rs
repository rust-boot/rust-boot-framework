//! The shared `TxState<D>` transaction guard (ADR-0015, ADR-0002).

use std::any::type_name;

use crate::DataAccess;

/// Where a [`TxState`] guard is in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxStatus {
    /// Open transaction; drop will roll it back (RAII).
    Active,
    /// `commit` completed successfully.
    Committed,
    /// `rollback` completed, or `commit` failed (the native tx is consumed
    /// either way).
    RolledBack,
}

/// Transaction guard: an owned native `Tx` plus a lifecycle state machine
/// (ADR-0015). The single guard shape all integrations hand out — they supply
/// `begin`/`commit`/`rollback` through the [`DataAccess`] marker seam; the
/// RAII semantics live here once.
///
/// The usage contract (ADR-0002 §Decision.1):
///
/// ```ignore
/// let mut tx = TxState::<SeaOrm>::begin(&pool).await?;
/// let order = save_order(tx.executor(), req).await?; // &mut threading, ADR-0010
/// decrement_inventory(tx.executor(), items).await?;
/// tx.commit().await?; // early return / Err / panic ⇒ drop ⇒ native rollback
/// ```
///
/// **Drop-rollback contract.** `Drop` never awaits. While the guard is
/// `Active` it owns the native transaction; dropping the guard drops the
/// native `Tx`, whose own documented `Drop` rolls the connection back / resets
/// it before returning it to the pool. After `commit`/`rollback` the native
/// `Tx` has already been moved out (`Option::take`), so the guard's `Drop` is
/// a no-op. This is what makes the guard testable with a fake driver and keeps
/// `rust-boot-data` free of any ORM-specific cleanup.
///
/// `commit`/`rollback` consume the guard, so it cannot be used after
/// completion; `executor` hands out `&mut D::Tx`, so the connection cannot
/// outlive the guard either (borrow-checker-enforced scope).
pub struct TxState<D: DataAccess> {
    inner: Option<D::Tx>,
    status: TxStatus,
}

impl<D: DataAccess> std::fmt::Debug for TxState<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TxState")
            .field("driver", &type_name::<D>())
            .field("status", &self.status)
            .finish()
    }
}

impl<D: DataAccess> TxState<D> {
    /// Begin a transaction via the marker seam and wrap it as an `Active`
    /// guard.
    pub async fn begin(pool: &D::Pool) -> Result<Self, D::Error> {
        Ok(Self::new(D::begin(pool).await?))
    }

    /// Wrap an already-begun native transaction as an `Active` guard
    /// (ADR-0015 `new`).
    pub fn new(tx: D::Tx) -> Self {
        Self {
            inner: Some(tx),
            status: TxStatus::Active,
        }
    }

    /// Current lifecycle state.
    pub fn status(&self) -> TxStatus {
        self.status
    }

    /// Mutable access to the native transaction for running queries — the
    /// `&mut` threading from ADR-0010.
    ///
    /// Only reachable while the guard is alive, and each borrow keeps the
    /// guard borrowed, so the native tx cannot escape the transaction scope.
    pub fn executor(&mut self) -> &mut D::Tx {
        self.inner
            .as_mut()
            .expect("TxState: native tx moved out (unreachable in safe code)")
    }

    /// Commit the native transaction, consuming the guard.
    ///
    /// If the native commit fails the guard reports [`TxStatus::RolledBack`] —
    /// the native `Tx` is consumed either way, and failed commits leave the
    /// connection rolled back/reset by the driver.
    pub async fn commit(mut self) -> Result<(), D::Error> {
        let Some(tx) = self.inner.take() else {
            return Ok(());
        };
        match D::commit(tx).await {
            Ok(()) => {
                self.status = TxStatus::Committed;
                Ok(())
            }
            Err(e) => {
                self.status = TxStatus::RolledBack;
                Err(e)
            }
        }
    }

    /// Roll the native transaction back, consuming the guard.
    pub async fn rollback(mut self) -> Result<(), D::Error> {
        let Some(tx) = self.inner.take() else {
            return Ok(());
        };
        match D::rollback(tx).await {
            Ok(()) => {
                self.status = TxStatus::RolledBack;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// `true` while the transaction is still open (drop will roll back).
    pub fn is_active(&self) -> bool {
        self.status == TxStatus::Active
    }
}

impl<D: DataAccess> Drop for TxState<D> {
    fn drop(&mut self) {
        // No async work here — correctness is delegated to the owned native
        // Tx's Drop (see the type-level contract). If `inner` is still
        // `Some`, the field drop right after this body runs the driver's
        // rollback/reset.
        if self.status == TxStatus::Active && self.inner.is_some() {
            tracing::debug!(
                driver = type_name::<D>(),
                "transaction guard dropped while Active — native tx Drop performs rollback"
            );
        }
    }
}
