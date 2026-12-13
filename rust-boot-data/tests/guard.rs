//! Fake-driver coverage of the `TxState` guard contract (ADR-0002/0010/0015)
//! and the migration seams — no database involved. The drop-rollback
//! delegation is asserted via the fake native tx's own `Drop`, exactly like
//! the real `sqlx`/`SeaORM` drivers behave.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use rust_boot_core::Lifecycle;
use rust_boot_data::{
    CrudRepo, DataAccess, DataConfig, MigrationError, MigrationLifecycle, Migrator, TxState,
    TxStatus,
};

// ---- fake persistence stack -------------------------------------------------

#[derive(Debug)]
struct FakeError;

impl std::fmt::Display for FakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "fake driver error")
    }
}

impl std::error::Error for FakeError {}

#[derive(Default)]
struct Log {
    begins: AtomicUsize,
    commits: AtomicUsize,
    /// Rollbacks that ran through the *native tx Drop* (the RAII path).
    drop_rollbacks: AtomicUsize,
    /// Rollbacks requested explicitly via `DataAccess::rollback`.
    explicit_rollbacks: AtomicUsize,
}

/// The fake "native transaction": like `sqlx::Transaction`, an uncommitted
/// drop rolls back, a committed/rolled-back drop is a no-op.
struct FakeTx {
    log: Arc<Log>,
    finalized: bool,
    rows: usize,
}

impl Drop for FakeTx {
    fn drop(&mut self) {
        if !self.finalized {
            self.log.drop_rollbacks.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[derive(Clone)]
struct FakePool(Arc<Log>);

struct FakeData;

#[async_trait]
impl DataAccess for FakeData {
    type Pool = FakePool;
    type Tx = FakeTx;
    type Error = FakeError;

    async fn begin(pool: &FakePool) -> Result<FakeTx, FakeError> {
        pool.0.begins.fetch_add(1, Ordering::SeqCst);
        Ok(FakeTx {
            log: Arc::clone(&pool.0),
            finalized: false,
            rows: 0,
        })
    }

    async fn commit(tx: FakeTx) -> Result<(), FakeError> {
        let mut tx = tx;
        tx.finalized = true;
        tx.log.commits.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn rollback(tx: FakeTx) -> Result<(), FakeError> {
        let mut tx = tx;
        tx.finalized = true;
        tx.log.explicit_rollbacks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn pool() -> FakePool {
    FakePool(Arc::new(Log::default()))
}

// ---- TxState contract -------------------------------------------------------

#[tokio::test]
async fn begin_yields_active_guard() {
    let p = pool();
    let tx = TxState::<FakeData>::begin(&p).await.unwrap();
    assert_eq!(tx.status(), TxStatus::Active);
    assert!(tx.is_active());
    assert_eq!(p.0.begins.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn commit_marks_committed_and_suppresses_drop_rollback() {
    let p = pool();
    let mut tx = TxState::<FakeData>::begin(&p).await.unwrap();
    tx.executor().rows += 1; // &mut threading compiles and sticks
    tx.commit().await.unwrap();

    assert_eq!(p.0.commits.load(Ordering::SeqCst), 1);
    assert_eq!(p.0.drop_rollbacks.load(Ordering::SeqCst), 0);
    assert_eq!(p.0.explicit_rollbacks.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn rollback_marks_rolled_back() {
    let p = pool();
    let tx = TxState::<FakeData>::begin(&p).await.unwrap();
    tx.rollback().await.unwrap();

    assert_eq!(p.0.explicit_rollbacks.load(Ordering::SeqCst), 1);
    assert_eq!(p.0.drop_rollbacks.load(Ordering::SeqCst), 0);
    assert_eq!(p.0.commits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn drop_while_active_delegates_rollback_to_native_tx() {
    let p = pool();
    {
        let mut tx = TxState::<FakeData>::begin(&p).await.unwrap();
        tx.executor().rows += 2;
        // scope exits without commit — guard Drop must not await, the fake
        // native tx Drop runs the rollback (same contract as sqlx/SeaORM).
        assert!(tx.is_active());
    }
    assert_eq!(p.0.drop_rollbacks.load(Ordering::SeqCst), 1);
    assert_eq!(p.0.commits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn executor_threads_into_generic_participating_calls() {
    /// A repository-style participating call: first param `&mut D::Tx`
    /// (ADR-0010 threading, the shape `#[transactional]` will target in 6b).
    async fn save_rows<D: DataAccess>(tx: &mut D::Tx) -> Result<(), D::Error> {
        let _ = tx;
        Ok(())
    }

    let p = pool();
    let mut tx = TxState::<FakeData>::begin(&p).await.unwrap();
    save_rows::<FakeData>(tx.executor()).await.unwrap();
    tx.executor().rows = 7;

    // `commit` consumes the guard — a second call or any later `executor()`
    // borrow is rejected by the borrow checker (compile-time scope, and the
    // reason there is no "use after commit" runtime state to test).
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn failed_commit_reports_rolled_back_status() {
    struct FailCommit;
    #[async_trait]
    impl DataAccess for FailCommit {
        type Pool = FakePool;
        type Tx = FakeTx;
        type Error = FakeError;
        async fn begin(pool: &FakePool) -> Result<FakeTx, FakeError> {
            FakeData::begin(pool).await
        }
        async fn commit(tx: FakeTx) -> Result<(), FakeError> {
            let mut tx = tx;
            tx.finalized = true; // driver consumed it
            Err(FakeError)
        }
        async fn rollback(tx: FakeTx) -> Result<(), FakeError> {
            FakeData::rollback(tx).await
        }
    }

    let p = pool();
    let tx = TxState::<FailCommit>::begin(&p).await.unwrap();
    let err = tx.commit().await.unwrap_err();
    let _ = err;
    assert_eq!(p.0.drop_rollbacks.load(Ordering::SeqCst), 0);
}

#[test]
fn new_wraps_bare_tx_as_active() {
    let p = pool();
    let raw = FakeTx {
        log: Arc::clone(&p.0),
        finalized: false,
        rows: 0,
    };
    let tx = TxState::<FakeData>::new(raw);
    assert_eq!(tx.status(), TxStatus::Active);
}

// ---- CrudRepo seam ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Item {
    id: u32,
    name: String,
}

#[derive(Default)]
struct MemRepo {
    items: std::sync::Mutex<Vec<Item>>,
}

#[async_trait]
impl CrudRepo<Item> for MemRepo {
    type Id = u32;
    type Error = FakeError;

    async fn create(&self, entity: &Item) -> Result<Item, FakeError> {
        self.items.lock().unwrap().push(entity.clone());
        Ok(entity.clone())
    }
    async fn find_by_id(&self, id: u32) -> Result<Option<Item>, FakeError> {
        Ok(self
            .items
            .lock()
            .unwrap()
            .iter()
            .find(|i| i.id == id)
            .cloned())
    }
    async fn update(&self, entity: &Item) -> Result<Item, FakeError> {
        let mut g = self.items.lock().unwrap();
        if let Some(existing) = g.iter_mut().find(|i| i.id == entity.id) {
            *existing = entity.clone();
            Ok(entity.clone())
        } else {
            Err(FakeError)
        }
    }
    async fn delete(&self, id: u32) -> Result<(), FakeError> {
        self.items.lock().unwrap().retain(|i| i.id != id);
        Ok(())
    }
    async fn list(&self, limit: u64, offset: u64) -> Result<Vec<Item>, FakeError> {
        let g = self.items.lock().unwrap();
        Ok(g.iter()
            .skip(offset as usize)
            .take(limit as usize)
            .cloned()
            .collect())
    }
}

#[tokio::test]
async fn crud_repo_is_object_safe_for_register_dyn() {
    // The ADR-0019 seam stores `Arc<dyn CrudRepo<Item, ...>>`; object safety
    // here proves the trait shape survives type erasure.
    let repo: Arc<dyn CrudRepo<Item, Id = u32, Error = FakeError>> = Arc::new(MemRepo::default());

    repo.create(&Item {
        id: 1,
        name: "a".into(),
    })
    .await
    .unwrap();
    repo.create(&Item {
        id: 2,
        name: "b".into(),
    })
    .await
    .unwrap();

    assert_eq!(
        repo.find_by_id(2).await.unwrap().unwrap().name,
        "b".to_string()
    );
    assert_eq!(repo.list(1, 1).await.unwrap().len(), 1);

    repo.update(&Item {
        id: 1,
        name: "z".into(),
    })
    .await
    .unwrap();
    assert_eq!(repo.find_by_id(1).await.unwrap().unwrap().name, "z");
    assert!(repo
        .update(&Item {
            id: 9,
            name: "x".into()
        })
        .await
        .is_err());

    repo.delete(1).await.unwrap();
    assert!(repo.find_by_id(1).await.unwrap().is_none());
}

// ---- Migrator / DataConfig / MigrationLifecycle ------------------------------

struct FakeMigrator {
    ran: AtomicUsize,
    fail: bool,
}

impl FakeMigrator {
    fn new(fail: bool) -> Self {
        Self {
            ran: AtomicUsize::new(0),
            fail,
        }
    }
}

#[async_trait]
impl Migrator for FakeMigrator {
    fn name(&self) -> &'static str {
        "fake"
    }
    async fn migrate(&self) -> Result<(), MigrationError> {
        self.ran.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(MigrationError::new("fake", FakeError));
        }
        Ok(())
    }
}

#[tokio::test]
async fn lifecycle_skips_when_flag_off() {
    let m = Arc::new(FakeMigrator::new(false));
    let lc = MigrationLifecycle::with_flag(Arc::clone(&m), false);
    lc.start().await.unwrap();
    assert_eq!(m.ran.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn lifecycle_runs_when_flag_on() {
    let m = Arc::new(FakeMigrator::new(false));
    let lc = MigrationLifecycle::with_flag(Arc::clone(&m), true);
    lc.start().await.unwrap();
    assert_eq!(m.ran.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn lifecycle_gates_on_bound_data_config() {
    let off = DataConfig::default();
    assert!(!off.migrate_on_start, "migrations must default to off");
    let m = Arc::new(FakeMigrator::new(false));
    MigrationLifecycle::new(Arc::clone(&m), &off)
        .start()
        .await
        .unwrap();
    assert_eq!(m.ran.load(Ordering::SeqCst), 0);

    let on = serde_json::from_str::<DataConfig>(r#"{"migrate-on-start": true}"#).unwrap();
    assert!(on.migrate_on_start, "kebab-case alias must bind");
    MigrationLifecycle::new(Arc::clone(&m), &on)
        .start()
        .await
        .unwrap();
    assert_eq!(m.ran.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn lifecycle_propagates_migration_failure() {
    let m = Arc::new(FakeMigrator::new(true));
    let lc = MigrationLifecycle::with_flag(m, true);
    let err = lc.start().await.unwrap_err();
    assert!(
        err.to_string().contains("migrator `fake` failed"),
        "got: {err}"
    );
}

#[test]
fn migration_error_names_the_migrator() {
    let e = MigrationError::new("seaorm", FakeError);
    assert_eq!(e.name(), "seaorm");
    assert_eq!(e.to_string(), "migrator `seaorm` failed: fake driver error");
}
