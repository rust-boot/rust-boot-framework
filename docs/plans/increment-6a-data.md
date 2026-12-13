# Increment 6a Plan — Data Layer (guard + SeaORM + sqlx)

**Sources:** LLD-04 (`docs/lld/04-rust-boot-data.md`), ADR-0002/0004/0009/0010/0015/0018.
**Scope decisions (agreed):**
- **6a (this increment):** `rust-boot-data` boundary + `TxState<Tx>` guard + **two starters**
  (SeaORM → sqlx) + repository seam + migrations hook + example. Guard is the API.
- **6b (follow-on):** `#[transactional]` / `#[participates]` / `#[tx_source]` body-rewrite macro
  and `#[sea_repository]` / `#[finders]` derivation sugar — all proc-macro work behind
  `experimental-transactional` (macro) / integration features (sugar).
- **Diesel: deferred (scope call, 2026-11-25).** Not in 6a or 6b; sequenced after the guard is
  proven by two real starters. ADR-0017's v1 three-starter parity is **re-sequenced, not
  rejected**. Rationale: stale pins (`diesel-async` workspace pin 0.5 vs latest 0.10), 0.5's
  sqlite is a sync-connection wrapper only, and diesel-async exposes **no owned, movable
  transaction handle** (its API is closure-based `conn.transaction(f)`) — the boundary fit for
  Diesel needs its own design pass, not a forced fold-in. `rust-boot-data-diesel` stays scaffolded
  as a placeholder; `DataAccess` is not feature-gated per ORM anywhere in 6a, so adding the third
  starter later is purely additive (LLD-04 §6 already listed Diesel parity as *open*).
- **Tests:** sqlite in-process (`sqlite::memory:`) per starter; fake-driver unit tests for the
  guard state machine. No Docker/testcontainers in 6a.

---

## 1. Design resolutions (LLD-04 open items, reconciled against ADRs)

LLD-04 §2 predates ADR-0015 and shows a per-integration concrete guard; ADR-0015 decides a
**shared generic `TxState<Tx>`** instead. The LLD §2/§6 reconciliation and the seam ADR-0015
left to "pin in the LLD" are resolved here:

### R1 — `DataAccess` boundary (ADR-0010 + ADR-0015 combined)

```rust
// rust-boot-data/src/data_access.rs
#[async_trait::async_trait]
pub trait DataAccess: Send + Sync + 'static {
    type Pool: Clone + Send + Sync + 'static;
    type Tx: Send + 'static;                                   // owned native tx, no GAT
    type Error: std::error::Error + Send + Sync + 'static;     // native error, named by impl

    async fn begin(pool: &Self::Pool) -> Result<Self::Tx, Self::Error>;
    async fn commit(tx: Self::Tx) -> Result<(), Self::Error>;
    async fn rollback(tx: Self::Tx) -> Result<(), Self::Error>;
}
```

- `begin` returns the **native owned `Tx`** (not `TxState`) — ADR-0010's shape unchanged;
  the guard is constructed on top of it by the shared helper (R2).
- `commit`/`rollback` are associated fns on the integration's **local marker struct**
  (`SeaOrm`, `Sqlx<DB>`; a future `Diesel<C>` when that starter lands). This is the
  commit/rollback seam ADR-0015 asked to pin: the impls live in the integration crate, calling
  the native methods. No orphan-rule violation (`DataAccess` is rust-boot-data's trait,
  implemented in the starter crate for a **local marker** — allowed), no `Box<dyn>` closure
  plumbing.
- LLD-04's table of native types, for the two starters in scope: SeaORM
  `DatabaseConnection`/`DatabaseTransaction`/`DbErr`; sqlx `Pool<DB>`/
  `Transaction<'static, DB>`/`sqlx::Error`.

### R2 — `TxState` shared guard (ADR-0015), generic over the `DataAccess` marker

```rust
// rust-boot-data/src/tx.rs
pub enum TxStatus { Active, Committed, RolledBack }

pub struct TxState<D: DataAccess> {
    inner: Option<D::Tx>,          // owned native tx; Drop-rollback delegated to it
    status: TxStatus,
}

impl<D: DataAccess> TxState<D> {
    pub async fn begin(pool: &D::Pool) -> Result<Self, D::Error>;  // wraps D::begin
    pub fn executor(&mut self) -> &mut D::Tx;                      // &mut threading (ADR-0010)
    pub fn status(&self) -> &TxStatus;
    pub async fn commit(mut self) -> Result<(), D::Error>;         // consumes; take() + D::commit
    pub async fn rollback(mut self) -> Result<(), D::Error>;       // consumes; take() + D::rollback
}
// Drop: no async work. If still Active, `inner` drops ⇒ native Tx's own Drop performs the
// connection rollback/reset (documented behavior of sqlx and sea_orm guards). No-op after
// commit/rollback because those `take()` the inner before awaiting.
```

Key property (the reason this is testable without a DB): **`TxState` never needs to await in
`Drop`**; correctness of rollback-on-scope-exit is delegated to the owned native `Tx`. The
shared guard adds only the state machine, status introspection, and "cannot use after complete".
`commit(self)`/`rollback(self)` consume the guard; `executor(&mut self)` keeps the native tx
borrow-checker-scoped (ADR-0002 §Decision.1 usage shape, unchanged).

> Note: parameterized as `TxState<D: DataAccess>` rather than `TxState<Tx>` (ADR-0015's sketch)
> because commit/rollback must call through the marker seam (R1). Same object, one type
> parameter that carries `Tx` and `Error` for free.

### R3 — Repository seam (LLD-04 §3), macros deferred

- `rust-boot-data`: `trait CrudRepo<E>` (`create/find_by_id/update/delete/list`, `#[async_trait]`)
  — ORM-agnostic CRUD seam + a `mockall`-friendly pattern (documented in `rust-boot-test` §later).
- `rust-boot-data-seaorm`: `SeaCrudRepo<E: EntityTrait>` generic impl over
  `Arc<DatabaseConnection>` — hand-written, no proc-macro. `#[sea_repository]` and `#[finders]`
  sugar → **6b**.
- Repositories take `&mut D::Tx` (or the native executor) for tx-participating methods so
  ADR-0010's `&mut` threading is the visible API.

### R4 — Migrations + startup hook (LLD-04 §4, pragmatic wiring)

- `rust-boot-data`: `trait Migrator` (`name`, `async migrate() -> Result<(), MigrationError>`)
  and `DataConfig { migrate_on_start: bool }` (`#[config(prefix = "data")]`).
- Starter impls: SeaORM `MigratorTrait::up`; sqlx `sqlx::migrate::Migrator::new(path)` (runtime,
  not the `sqlx::migrate!` compile-time macro — avoids build-script coupling in the workspace).
- **Wiring deviation, recorded:** LLD-04 says "between `assemble()` and `Lifecycle::start()`".
  6a ships `MigrationLifecycle<D: DataAccess, M: Migrator>` — a `Lifecycle` component whose
  `start()` runs `M::migrate()` when `DataConfig::migrate_on_start` is true — so migrations run
  inside `ctx.start()` in dependency order (migrator depends on pool, pool is registered by the
  app), before the body serves traffic. Full config-driven conditional wiring is Increment 10
  (autoconfigure) territory; 6a apps opt in by registering the component.

### R5 — DI integration (consistent with Increments 1–5)

- Pools are **concrete components**: `#[component]`-style `builder.register(pool)`; handlers
  `Inject<DatabaseConnection>` / `Inject<SqlxPool<Sqlite>>` resolve via TypeId (TypeId-only,
  post-Option-3 refactor).
- Repositories over trait objects use the **ADR-0019 seam**: `register_dyn::<dyn CrudRepo<E>, _>`
  + `get_dyn`/`Inject<dyn CrudRepo<E>>`.
- `rust-boot-data` does **not** enter the web stack; no core changes (core stays HTTP-free
  and data-free).

### R6 — Feature taxonomy / mutual exclusion: deferred

`data-seaorm`/`data-sqlx`/`data-diesel` umbrella features + `compile_error!` mutual exclusion
(LLD-02 §1) belong to the umbrella `rust-boot-framework` crate in Increment 10. 6a keeps the workspace
crates independent (seaorm + sqlx active; diesel scaffolded-but-deferred) — no new umbrella
features, no `experimental-transactional` surface yet.

---

## 2. Testing strategy

1. **Guard unit tests (no DB):** in `rust-boot-data`, a `FakeData` marker implementing
   `DataAccess` over an in-memory fake `Tx` (records begin/commit/rollback calls). Assert:
   status transitions, commit-after-complete impossible, drop-while-active delegates inner drop
   (fake's own Drop records rollback), `&mut` executor threading. This is where Drop-rollback
   is tested **deterministically**.
2. **Per-starter real-DB tests (sqlite in-process):**
   - `data-seaorm`: `Database::connect("sqlite::memory:")`; commit persists row; `?`-early-return
     rolls back; drop guard rolls back; `SeaCrudRepo<E>` CRUD round-trip over a tiny entity.
   - `data-sqlx`: `SqlitePool` (max_connections 1); same four assertions with `Sqlx<Sqlite>`.
3. **Workspace:** every step keeps `cargo test --workspace` green, clippy-clean (lib crates),
   `cargo fmt` clean — increment rules unchanged.

---

## 3. Steps (each: code + tests + commit)

**Step 1 — `rust-boot-data` core boundary** (the crate, no integrations)
- `data_access.rs` (R1), `tx.rs` `TxState` (R2), `repository.rs` `CrudRepo` (R3),
  `migrate.rs` `Migrator`/`MigrationError` + `DataConfig` (R4), `error.rs` minimal.
- `Cargo.toml`: add `serde`, `rust-boot-macros` (for `#[config]`) — verify dep-cycle (macros must
  not depend on data; it doesn't).
- Fake-driver unit tests. **Verify:** `cargo test -p rust-boot-data` green; clippy clean.
- Commit: `feat(data): Increment 6a step 1 — DataAccess boundary + TxState guard + repo/migrate seams`

**Step 2 — SeaORM starter (default)**
- Workspace pin: add `sqlx-sqlite`-equivalent features to `sea-orm` (`sqlx-sqlite`, keep
  `runtime-tokio`; bump `sea-orm` placeholder if needed — verify `begin()` → owned
  `DatabaseTransaction` compiles per ADR-0010).
- `SeaOrm` marker + `DataAccess` impl; `SeaPool::from_url` builder; `SeaCrudRepo<E>`;
  `SeaMigrator` over `MigratorTrait`; `MigrationLifecycle`; sqlite tests.
- Commit: `feat(data-seaorm): Increment 6a step 2 — SeaORM starter (DataAccess + TxState + repo + migrations)`

**Step 3 — sqlx starter**
- Pins: `sqlx` add `sqlite` (+ keep postgres) features.
- `Sqlx<DB>` marker over `Pool<DB>`/`Transaction<'static, DB>`; typed query example; sqlite
  tests. Commit: `feat(data-sqlx): Increment 6a step 3 — sqlx starter`

**Step 4 — Example update: `examples/web-demo` becomes a full-stack demo**
- Add SeaORM + sqlite: `orders` table + migration, `OrderRepository` (`Inject<dyn
  CrudRepo<order::Model>>` via `register_dyn`), `POST /orders` using `TxState::<SeaOrm>::begin`
  guard + commit, `GET /orders` list; `data.migrate_on_start = true`; pool registered as
  component before `run_with`.
- Manual smoke: real server, insert + list + rollback-on-validation-error (400 path).
- Commit: `feat(examples): Increment 6a step 4 — web-demo gains SeaORM sqlite persistence`

**Step 5 — Docs sync + plan reconciliation**
- `docs/lld/04-rust-boot-data.md`: replace §2 concrete-guard example with `TxState<D>` (R2),
  mark §6 open items resolved (guard location → ADR-0015 via R2; begin-source/macros → 6b),
  record R4 wiring deviation, and re-sequence the Diesel row (ADR-0017 deferred, placeholder
  crate retained).
- `progress-plan.md`: split Increment 6 → 6a (done list) + 6b (macros deferred, with rationale)
  + Diesel-deferred note (ADR-0017 amendment pointer); update §8.
- README: status line + Implemented table (data layer row: guard + seaorm + sqlx, diesel
  deferred).
- ADR-0017: add an amendment/status note (v1 parity retained as the target; sequencing changed
  by user scope decision — 6a ships two of three starters).
- Commit: `docs: Increment 6a complete — LLD-04 reconciliation + plan/README/ADR-0017 sync`

---

## 4. Definition of done

- `cargo test --workspace` green (≥66 + new tests), clippy clean on lib crates, `cargo fmt` clean.
- `DataAccess` boundary implemented and proven by **two** starters (SeaORM + sqlx); ADR-0017's
  third (Diesel) explicitly deferred with rationale on record, placeholder crate untouched.
- Guard semantics (state machine + drop-delegation) unit-tested with fake driver; real sqlite
  round-trips in each starter's tests.
- web-demo exercises pool-as-component + `Inject<dyn CrudRepo>` + guard-commit + migration flag.
- LLD-04 reconciled (no stale concrete-guard example), progress-plan records 6a/6b split +
  Diesel deferral, ADR-0017 carries a sequencing note.

## 5. Risks & mitigations

| Risk | Mitigation |
|---|---|
| SeaORM 1.x API drift vs ADR-0010 assumptions (`begin()` ownedness) | Step 2 compile gate first thing; fix shapes before tests |
| Boundary shape turns out Diesel-hostile (no owned tx handle) | Deferred precisely so this doesn't block 6a; when Diesel is picked up, R1's marker seam gets a design pass first |
| sqlite single-writer races in pool tests | `max_connections(1)` for sqlx pools; serialized assertions |
| `in-memory` db across pool connections | unique `file::memory:?cache=shared` URI or single connection; verify per starter |
| Macro-free guard usage feels verbose vs `@Transactional` | Expected: guard is the supported API (ADR-0002); 6b closes the ergonomics gap |

---

## 6. Implementation notes (deviations recorded during 6a)

- **Core addition (contradicts R5's "no core changes" wording):** the plan's
  R6 assumed `builder.register(pool)` existed; it didn't — only
  `register_dyn`. Shipped `ContextBuilder::register::<T>(Arc<T>)` in
  rust-boot-core (concrete pre-built leaf, Any-keyed, no data/HTTP knowledge;
  ADR-0008-consistent) + duplicate validation + `Missing` diagnostic update.
  Commit `0450333`.
- **`CrudRepo::Id` relaxed `Copy` → `Clone`** (LLD-04 pinned Copy): SeaORM's
  `PrimaryKeyTrait::ValueType` carries no `Copy` bound, so `Copy` made generic
  repos impossible for `String`/`Uuid` keys.
- **`SeaCrudRepo::update` promotes `Unchanged`→`Set`** — empirically required:
  `DeriveEntityModel`'s `From<Model> for ActiveModel` marks every field
  `Unchanged`; SeaORM's UPDATE only SETs `Set` values → without promotion the
  update silently no-ops (caught by the step-2 test suite, live-probed).
- **Markers use `PhantomData<fn() -> …>`** — `sqlx::Database` /
  `sea_orm_migration::MigratorTrait` are Send-not-Sync; a value phantom would
  deny the marker `Sync` that `DataAccess`/`Migrator` require.
- **`MigrationLifecycle<M: Migrator + ?Sized>`** so the dyn seam works for
  app-side `#[component(lifecycle)]` wrappers (web-demo `DbBootstrap`).
