# 0010. `DataAccess` boundary: owned `Tx` + `&mut` threading (no GAT)

- **Status:** accepted
- **Date:** 2026-11-21

## Context

ADR-0004 mandates a narrow data-access boundary: pool acquisition + executor/tx,
explicitly *not* abstracting query building or execution. The open question was how
to express the "executor" associated type: as a lifetime-parameterized **GAT**
(`type Executor<'a>`, mirroring `sqlx::Executor<'c>`) or as an owned type threaded by
**`&mut`**.

The GAT form is only necessary if the boundary itself runs queries generically over
both `&Pool` and `&mut Transaction`. ADR-0004 forbids exactly that. Query execution
lives inside each integration crate using its native types, so the lifetime-generic
`Executor<'c>` never crosses the rust-boot boundary.

## Decision

**`DataAccess` exposes an owned `Tx` associated type with no lifetime; consumers
thread `&mut Tx` to the integration crate's native query API. No GAT.**

```rust
#[async_trait]
pub trait DataAccess {
    type Pool: Clone + Send + Sync + 'static;
    type Tx: Send + 'static;                  // owned transaction guard
    async fn begin(pool: &Self::Pool) -> Result<Self::Tx>;
    // no query methods — commit/rollback live on Tx in the integration crate
}
```

- **sqlx:** `Pool = sqlx::PgPool`, `Tx = sqlx::Transaction<'static, Postgres>` —
  `pool.begin()` returns an owned `'static` transaction (it owns the checked-out
  `PoolConnection`), so no lifetime appears in the associated type.
- **SeaORM:** `Pool = DatabaseConnection`, `Tx = DatabaseTransaction`.
- **Diesel-async:** analogous owned types (weaker async story, same shape).

## Consequences

**Easier:**
- Clean `#[async_trait]` compatibility — no GAT × async-trait/RPITIT friction.
- Trivially implementable for sqlx/SeaORM/Diesel-async.
- Keeps the boundary narrow, honoring ADR-0004's anti-leaky-abstraction guardrail.

**Harder / trade-offs:**
- No generic `run_query` over "`&Pool` vs `&mut Tx`" at the boundary — but that
  capability is explicitly out of scope per ADR-0004.

**Risks / follow-ups:**
- Define the exact `Tx` bound set (Send/`'static`/unpin?) in the LLD
  (`lld/04-rust-boot-data.md`); the `#[transactional]` body-rewriting macro (ADR-0009)
  must work against this owned-`Tx` shape.

## Related

- Implements ADR-0004's boundary.
- Consistent with ADR-0002 (guard) and ADR-0009 (body-rewrite macro, no ambient tx).
- Resolves open question #4 in `hld/03-web-data-cross-cutting.md`.
- Supersedes: none.
