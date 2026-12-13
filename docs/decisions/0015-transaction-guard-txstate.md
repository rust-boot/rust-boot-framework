# 0015. Transaction guard: shared `TxState<Tx>` helper in `rust-boot-data`

- **Status:** accepted
- **Date:** 2026-11-21

## Context

ADR-0010 defines `DataAccess` with an owned `Tx` associated type and puts
commit/rollback "on the guard." The LLD raised where that guard type lives:

- **Per-integration concrete guards** — each of `data-seaorm`/`data-sqlx`/`data-diesel`
  defines its own guard type. Blocked by the orphan rule: `rust-boot-data` cannot impl a
  guard trait for `sqlx::Transaction` or `sea_orm::DatabaseTransaction` (foreign types),
  so the shared semantics (RAII rollback, state machine) would be duplicated.
- **Shared `TxState<Tx>` helper** — a generic wrapper in `rust-boot-data` that owns any
  `Tx` and provides the guard semantics once; each integration constructs it with its
  native transaction type.

## Decision

**Use a shared generic `TxState<Tx>` in `rust-boot-data` as the single transaction
guard. Integrations construct it; they do not define their own guard types.**

```rust
// rust-boot-data — shared guard, generic over the native Tx (ADR-0010)
pub enum TxStatus { Active, Committed, RolledBack }

pub struct TxState<Tx> {
    inner: Option<Tx>,
    status: TxStatus,
}

impl<Tx> TxState<Tx> {
    pub fn new(tx: Tx) -> Self;             // Active by construction
    pub fn executor(&mut self) -> &mut Tx;  // run queries (thread &mut — ADR-0010)
    pub async fn commit(self) -> Result<(), Error>;  // consumes, sets Committed
    pub async fn rollback(self) -> Result<(), Error>;
}

impl<Tx> Drop for TxState<Tx> {
    // rolls back automatically if status is still Active (RAII — ADR-0002/0009)
}
```

- `DataAccess::begin(pool) -> Result<TxState<Self::Tx>>`; the integration's `begin`
  wraps its native `Tx` (`sqlx::Transaction<'static, …>`, `DatabaseTransaction`, etc.).
- `executor()` hands out `&mut Tx` to the integration's native query API — consistent
  with ADR-0010's "thread `&mut`" contract and ADR-0009's body-rewrite `#[transactional]`.

## Consequences

**Easier:**
- Guard semantics (state machine, RAII rollback, commit/rollback) are written once,
  not three times; no orphan-rule workarounds.
- `#[transactional]` body-rewriting (ADR-0009) targets a single `TxState<Tx>` shape.

**Harder / trade-offs:**
- The generic wrapper must be `Send + 'static`-compatible with each native `Tx`;
  commit/rollback must be defined in terms the integration supplies (an internal
  `TxDriver`/`AsyncCommit` seam), keeping `rust-boot-data` itself ORM-agnostic.

**Risks / follow-ups:**
- Pin the internal commit/rollback seam in the LLD so `TxState<Tx>` does not leak
  ORM specifics into `rust-boot-data`.

## Related

- Implements ADR-0010 (owned `Tx`), ADR-0002/0009 (guard, RAII rollback).
- Resolves LLD open decision #2 (`lld/04-rust-boot-data.md`).
- **Shipped in Increment 6a** (`docs/plans/increment-6a-data.md`): the seam is
  pinned as `begin`/`commit`/`rollback` associated fns on the `DataAccess`
  marker (implemented per starter crate on a local marker type — orphan-rule
  clean), and the guard ships parameterized on the marker, `TxState<D:
  DataAccess>`, which carries `Tx`/`Error` for free. Drop never awaits;
  rollback-on-scope-exit delegates to the native `Tx`'s own Drop.
- Supersedes: none.
