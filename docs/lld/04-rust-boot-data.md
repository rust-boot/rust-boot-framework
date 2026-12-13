# LLD — rust-boot-data

**Purpose:** Specify the narrow pluggable data-access boundary (ADR-0004/0010), the transaction guard and its Drop-rollback semantics (ADR-0002/0009), the repository trait pattern + SeaORM-side query derivation, migrations, and the `#[transactional]` body-rewriting macro *contract* (not implementation).

**Feeds from:** HLD-01 §5–6, HLD-03 §3–4, ADR-0002/0004/0009/0010/0015/0017.

**Feeds into:** `lld/01` (data components wire through the registry), `lld/05` (health checks on pools), `lld/06` (mapping table).

> **Reconciled 2026-11-25 against the Increment 6a implementation**
> (`docs/plans/increment-6a-data.md`): §1/§2 now describe the shipped
> marker-seam `DataAccess` + shared `TxState<D>` guard per ADR-0015 (the
> earlier per-integration concrete guard predated it); §3 records the
> `CrudRepo::Id` relaxation; §4 records the lifecycle-hook placement of
> migrations; §5 (the macro) and the finder sugar are **Increment 6b**;
> the Diesel starter is **re-sequenced** (ADR-0017 sequencing note).

---

## 1. `DataAccess` — the boundary (owned `Tx`, no GAT — ADR-0010/0015)

```rust
// rust-boot-data/src/data_access.rs

#[async_trait::async_trait]
pub trait DataAccess: Send + Sync + 'static {
    type Pool: Clone + Send + Sync + 'static;
    type Tx: Send + 'static;                                  // owned native transaction
    type Error: std::error::Error + Send + Sync + 'static;    // (ADR-0010 left this open; fixed here)

    async fn begin(pool: &Self::Pool) -> Result<Self::Tx, Self::Error>;
    async fn commit(tx: Self::Tx) -> Result<(), Self::Error>;
    async fn rollback(tx: Self::Tx) -> Result<(), Self::Error>;
    // no query methods — execution stays native, inside each integration crate (ADR-0004 §Decision.2)
}
```

The boundary abstracts **pool acquisition + transaction lifecycle only**.
`commit`/`rollback` are associated functions on the integration's **local
marker struct** — this is the commit/rollback seam ADR-0015 asked to pin:
each starter implements the framework trait for its own marker and the bodies
call the native methods. (A shared trait implemented *for the native `Tx`
type* would hit the orphan rule from inside the starter crate: foreign trait,
foreign type. The marker seam is what keeps `TxState` shared.)

| Integration | `Pool` | `Tx` | `Error` |
|---|---|---|---|
| SeaORM (shipped, 6a) | `sea_orm::DatabaseConnection` | `sea_orm::DatabaseTransaction` | `sea_orm::DbErr` |
| sqlx (shipped, 6a) | `sqlx::Pool<DB>` | `sqlx::Transaction<'static, DB>` | `sqlx::Error` |
| Diesel-async (deferred — ADR-0017 sequencing note) | `AsyncPool<…>` | *no owned handle — needs its own design pass* | `diesel::result::Error` |

Marker impls as shipped:

```rust
// rust-boot-data-seaorm/src/data_access.rs
pub struct SeaOrm;
#[async_trait::async_trait]
impl DataAccess for SeaOrm {
    type Pool = sea_orm::DatabaseConnection;      // Clone (Arc-backed)
    type Tx = sea_orm::DatabaseTransaction;       // owned struct, no lifetime (verified, sea-orm 1.1)
    type Error = sea_orm::DbErr;
    async fn begin(pool: &Self::Pool) -> Result<Self::Tx, Self::Error> { pool.begin().await }
    async fn commit(tx: Self::Tx) -> Result<(), Self::Error> { tx.commit().await }
    async fn rollback(tx: Self::Tx) -> Result<(), Self::Error> { tx.rollback().await }
}

// rust-boot-data-sqlx/src/data_access.rs
pub struct Sqlx<DB: sqlx::Database>(PhantomData<fn() -> DB>);
#[async_trait::async_trait]
impl<DB: sqlx::Database> DataAccess for Sqlx<DB> {
    type Pool = sqlx::Pool<DB>;
    type Tx = sqlx::Transaction<'static, DB>;
    type Error = sqlx::Error;
    // begin/commit/rollback delegate to the native pool/tx methods
}
```

`pool.begin()` returns an owned `'static` transaction (it owns the checked-out
`PoolConnection`), so no lifetime appears in the associated type — exactly the
ADR-0010 contract, confirmed empirically against sqlx 0.8 / SeaORM 1.1.

> Implementation note: markers that are generic over a backend hold
> `PhantomData<fn() -> DB>`, not `PhantomData<DB>` — `sqlx::Database` and
> `MigratorTrait` are `Send` but **not `Sync`**, and a plain phantom would
> deny the marker the `Sync` `DataAccess`/`Migrator` require even though no
> value is ever stored.

---

## 2. The transaction guard (supported — ADR-0002/0015)

**One shared guard, generic over the marker** (ADR-0015 superseded this
section's original per-integration concrete `Transaction`):

```rust
// rust-boot-data/src/tx.rs

pub enum TxStatus { Active, Committed, RolledBack }

pub struct TxState<D: DataAccess> {
    inner: Option<D::Tx>,      // owned native tx; Drop-rollback delegated to it
    status: TxStatus,
}

impl<D: DataAccess> TxState<D> {
    pub async fn begin(pool: &D::Pool) -> Result<Self, D::Error>;  // wraps D::begin
    pub fn new(tx: D::Tx) -> Self;                                 // Active by construction
    pub fn executor(&mut self) -> &mut D::Tx;                      // &mut threading (ADR-0010)
    pub fn status(&self) -> TxStatus;
    pub async fn commit(mut self) -> Result<(), D::Error>;         // take() + D::commit
    pub async fn rollback(mut self) -> Result<(), D::Error>;       // take() + D::rollback
}

impl<D: DataAccess> Drop for TxState<D> {
    // Never awaits. While Active, `inner` is Some and its own Drop runs the
    // native rollback/reset (sqlx queues it before the pooled connection is
    // reused; sea-orm marks the tx not-open after commit, so a finalized
    // guard's Drop is a no-op). commit/rollback take() the inner first ⇒
    // the guard's Drop can never double-act.
}
```

**Drop-rollback semantics (the contract):**

- The guard's `Drop` never awaits. It relies on the native `Tx`'s documented
  "roll back on drop" behavior; integration tests (real sqlite, 6a) confirm
  the uncommitted work is invisible to the *next* operation on the pooled
  connection.
- `commit()`/`rollback()` take `self` (not `&mut self`) so the guard cannot be
  used after completion; a failed `commit` reports `RolledBack` (the native tx
  is consumed either way).
- Borrow-checker-enforced scope: `executor()` returns `&mut D::Tx`, so the
  connection cannot leak past the transaction.

Usage (ADR-0002 §Decision.1, as shipped — `SeaTx = TxState<SeaOrm>`):

```rust
async fn place_order(db: &DatabaseConnection, req: OrderRequest) -> Result<Order, AppError> {
    let mut tx = SeaTx::begin(db).await?;
    let order = save_order(tx.executor(), req.to_order()).await?;   // &mut tx threading
    decrement_inventory(tx.executor(), req.items()).await?;
    tx.commit().await?;                                             // Drop ⇒ rollback on early return
    Ok(order)
}
```

> sqlx participating calls run on the *connection*:
> `let conn: &mut SqliteConnection = guard.executor();` (deref coercion),
> then `query.execute(&mut *conn)` — the `Executor` impls live on the
> borrowed connection, not on `&mut Transaction`.

---

## 3. Repository trait pattern

`rust-boot-data` ships a minimal, ORM-agnostic CRUD seam (the trait to
implement + mock); query derivation is SeaORM-side only (ADR-0004
§Decision.4).

```rust
// rust-boot-data/src/repository.rs

#[async_trait::async_trait]
pub trait CrudRepo<E>: Send + Sync + 'static
where E: Send + Sync + 'static
{
    type Id: Clone + Send + Sync + 'static;   // 6a: Copy relaxed to Clone —
                                              // SeaORM's PrimaryKeyTrait::ValueType has no Copy bound
    type Error: std::error::Error + Send + Sync + 'static;

    async fn create(&self, entity: &E) -> Result<E, Self::Error>;
    async fn find_by_id(&self, id: Self::Id) -> Result<Option<E>, Self::Error>;
    async fn update(&self, entity: &E) -> Result<E, Self::Error>;
    async fn delete(&self, id: Self::Id) -> Result<(), Self::Error>;
    async fn list(&self, limit: u64, offset: u64) -> Result<Vec<E>, Self::Error>;
}
```

Services depend on `Arc<dyn CrudRepo<Order>>` (or a concrete impl) so tests
substitute `mockall` mocks (HLD-03 §3.2) — and register it through the
ADR-0019 `register_dyn` seam (`web-demo` does exactly this).

**Shipped in 6a (hand-written, generic):**

```rust
// rust-boot-data-seaorm/src/repository.rs
pub struct SeaCrudRepo<E: EntityTrait> { db: Arc<DatabaseConnection>, … }
impl<E> CrudRepo<E::Model> for SeaCrudRepo<E> { /* EntityTrait CRUD */ }
```

`create` inserts then re-reads by `last_insert_id` so DB-managed columns are
reflected (no identity map — `save`-like semantics). `update` must promote
the derive's `ActiveValue::Unchanged` columns to `Set` before calling
`E::update` — verified empirically: DeriveEntityModel's
`From<Model> for ActiveModel` marks **every** field `Unchanged`, and
SeaORM's UPDATE emits an empty SET (silent no-op) otherwise.

**Deferred to 6b (proc-macro sugar, SeaORM-side — NEVER in the shared
abstraction, per ADR-0004 §Decision.4):**

```rust
#[sea_repository(entity = "order")]      // generates a CrudRepo<order::Model> impl over EntityTrait
pub struct OrderRepository { pub db: Arc<sea_orm::DatabaseConnection> }

#[finders(entity = "order")]             // Spring Data JPA findBy… analogue
impl OrderRepository {
    async fn find_by_email(&self, email: &str) -> Result<Option<order::Model>, sea_orm::DbErr>;
}
```

| Spring | rust-boot |
|---|---|
| `JpaRepository<Order, Long>` interface | `trait CrudRepo<E>` + generic `SeaCrudRepo` (6a); `#[sea_repository]` impl (6b) |
| `findByEmail(..)` query derivation | `#[finders]` macro (SeaORM-side, **6b**) |
| Specifications / Criteria API | SeaORM `Select`/`QueryFilter` (no rust-boot wrapper) |
| Lazy loading / dirty checking | **absent** — eager/explicit `.find_with_related`, N+1 documented (HLD-03 §3.2) |

---

## 4. Migrations

Run at startup behind a config flag (off in tests by default), using the
chosen stack's tool (HLD-03 §3.3).

```rust
// rust-boot-data/src/migrate.rs

#[async_trait::async_trait]
pub trait Migrator: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    async fn migrate(&self) -> Result<(), MigrationError>;   // runs pending migrations
}

// config flag
#[config(prefix = "data")]
#[derive(serde::Deserialize)]
pub struct DataConfig {
    #[serde(default)]
    pub migrate_on_start: bool,     // default false (tests default off)
}

/// A Lifecycle hook that runs the registered Migrator when the flag is set.
/// `M: Migrator + ?Sized` so the ADR-0019 dyn seam (`Arc<dyn Migrator…>`)
/// works as well as a concrete starter migrator.
pub struct MigrationLifecycle<M: Migrator + ?Sized> { … }
```

- SeaORM (6a): `SeaMigrator<M: MigratorTrait>` bridges `sea-orm-migration`
  (`M::up(&db, None)` — the `seaql_migrations` tracking table + pending
  application come from SeaORM; `MigratorTrait` lives in `sea-orm-migration`,
  not `sea_orm`).
- sqlx (planned with the starter's query story):
  `sqlx::migrate::Migrator::new(path)` at runtime — **not** the compile-time
  `sqlx::migrate!` macro (keeps build-script coupling out of the workspace).
- **Hook placement (6a deviation, recorded):** this LLD's earlier text said
  the context invokes `Migrator::migrate()` *between* `assemble()` and
  `Lifecycle::start()`. The core exposes no interstitial hook; migrations run
  **inside `ctx.start()`** as a `Lifecycle` component (`MigrationLifecycle`,
  or an app-side `#[component(lifecycle)]` wrapper like web-demo's
  `DbBootstrap`). Components start in dependency order, so schema work still
  lands strictly before the body serves traffic. The autoconfigure machinery
  shipped in Increment 11, but a *default* migration runner is not
  auto-registered: its migrator wraps the async-created pool (which stays
  `ContextBuilder::register` in `main()` — increment-11 plan R5), so the
  lifecycle wrapper remains an explicit app registration.

---

## 5. `#[transactional]` body-rewriting macro — the CONTRACT (experimental, ADR-0002/0009/0018) — **Increment 6b**

`#[transactional]` is opt-in (`experimental-transactional`), unstable, no
semver promise. Its **only** permitted implementation is body-rewriting
(ADR-0009 §Decision.3); the task-local ambient-executor variant is formally
rejected. **6a shipped the guard; the macro targets exactly that `TxState<D>`
shape (§2) and starts from the contract below.**

```rust
// input
#[transactional]
async fn place_order(pool: &PgPool, req: OrderRequest) -> Result<Order, AppError> {
    save_order(&mut tx, req.to_order()).await?;
    decrement_inventory(&mut tx, req.items()).await?;
    Ok(order)
}

// conceptual expansion (the contract the macro must satisfy)
async fn place_order(pool: &PgPool, req: OrderRequest) -> Result<Order, AppError> {
    let mut tx = /* <begin source>.begin().await? */;
    let order = save_order(&mut tx, req.to_order()).await?;   // &mut tx threaded into marked calls
    decrement_inventory(&mut tx, req.items()).await?;
    tx.commit().await?;
    Ok(order)
    // early return / Err / panic ⇒ tx dropped ⇒ rollback (native Drop, §2)
}
```

**The contract — guarantees:**

1. **Guard as a local variable** (`let mut tx = …`), borrow-checker-owned;
   never task-local, never ambient (ADR-0009).
2. **`&mut tx` threading** through *marked* participating calls only. A call
   is "marked" if (a) its first parameter is `&mut Tx`/`&mut <Executor>` and
   its receiver is a repository/DAO type, or (b) it is annotated
   `#[participates]`. The macro rewrites marked calls to prepend `&mut tx`.
3. **Commit on `Ok` return; rollback on early-return/`Err`/panic** via the
   guard's `Drop` (ADR-0002 §Decision.2). The macro must identify the begin
   source: the `#[tx_source]` parameter (the pool/connection that owns
   `.begin()`), matching ADR-0002's `pool.begin().await?` example.

**The contract — what it REFUSES (compile-time rejection):**

| Refusal | Reason (ADR-0009) |
|---|---|
| `tokio::spawn` / `BootTask::spawn` in the body | transaction is `!Clone`, single-`&mut`, not movable across tasks |
| `select!` / `join!` / any `.await` that could escape the guard scope | cannot soundly close the escape hatch |
| task-local / ambient transaction access | formally rejected variant |
| nested `#[transactional]` | rejected (or flattened) — one guard per scope |

**Rollback-on-panic semantics:** the guard's `Drop` runs rollback
synchronously (native `Tx::Drop`). The macro must **not** attempt
`catch_unwind` recovery of a panicking transaction — documented footgun
(ADR-0009 §Consequences); a panic propagates and the transaction rolls back
via `Drop` before unwinding completes.

---

## 6. Decisions log (previously open, now resolved)

- **`DataAccess::Error` associated type vs. fixed `DataError`** — **resolved
  (shipped)**: associated `type Error` naming the native error (`DbErr`,
  `sqlx::Error`); no lossy wrapper (§1).
- **Guard type: per-integration concrete vs. shared generic** — **resolved
  by ADR-0015, shipped as `TxState<D: DataAccess>`** (§2). The parameter is
  the marker (`D`), not the bare `Tx`, so commit/rollback call through the
  marker seam (§1) — same object, `Tx`/`Error` come along for free.
- **`#[transactional]` begin-source identification (`#[tx_source]`)** —
  **6b** (ADR-0018 contract stands, §5).
- **Participating-call marking (`#[participates]`)** — **6b** (§5).
- **Whether `#[transactional]` ships at all** — **resolved: v1, experimental**
  (ADR-0018); sequenced after the guard is proven (6a plan split).
- **Diesel-async parity** — **re-sequenced** (ADR-0017 sequencing note,
  2026-11-25): 6a ships SeaORM + sqlx; diesel-async exposes no owned, movable
  transaction handle (its API is closure-based), so the boundary fit needs
  its own design pass. `rust-boot-data-diesel` remains a scaffold; adding it
  is purely additive to the marker seam.
