# 0017. Data starter parity: `data-sqlx` and `data-diesel` ship in v1 alongside SeaORM

- **Status:** accepted (sequencing amended 2026-11-25 — diesel re-sequenced)
- **Date:** 2026-11-21

## Context

ADR-0004 makes SeaORM the default and mandates a pluggable boundary. The LLD raised
whether the non-default integrations (`data-sqlx`, `data-diesel`) ship in v1 or defer,
given that Diesel is synchronous-first and parity is harder.

## Decision

**Ship all three data starters in v1: `data-seaorm` (default), `data-sqlx`, and
`data-diesel`.**

- `data-seaorm` — default, fully-supported (entities, async repositories, query-derivation sugar).
- `data-sqlx` — full parity via the owned-`Tx` boundary (ADR-0010) and `TxState` guard (ADR-0015).
- `data-diesel` — shipped via `diesel-async`; **documented reduced parity** (sync-first
  lineage, no SeaORM-style query-derivation sugar), but present and usable behind the
  boundary.

## Amendment (2026-11-25): Diesel re-sequenced within v1

Implementation scope decision (user): Increment 6a ships **`data-seaorm` +
`data-sqlx`**; `data-diesel` is re-sequenced to a later pass. **v1 three-starter
parity remains the goal — this changes sequence, not scope.** Technical reasons
surfaced during the 6a plan (see `docs/plans/increment-6a-data.md`): the
workspace `diesel-async` pin (0.5) is two majors stale, 0.5's sqlite backend is
a sync-connection wrapper, and diesel-async exposes **no owned, movable
transaction handle** (its API is closure-based `conn.transaction(f)`), so the
`DataAccess` fit needs its own design pass rather than a forced fold-in.
`rust-boot-data-diesel` remains a scaffold; the boundary is not
feature-gated per ORM, so the third starter is purely additive when picked up.
The LLD-04 §1 table and §6 decisions log record the same.

The three features are mutually exclusive (per `lld/02-rust-boot-autoconfigure.md`):
enabling more than one of `data-seaorm`/`data-sqlx`/`data-diesel` is a `compile_error!`.

## Consequences

**Easier:**
- The pluggable boundary (ADR-0004) is proven by three real integrations, not just one.
- Developers are never forced onto a single ORM even at v1.

**Harder / trade-offs:**
- Diesel integration carries the most risk (async story, fewer ergonomics); its scope is
  explicitly "works behind the boundary," not "feature parity with SeaORM."
- Three integrations must all satisfy the same `DataAccess` + `TxState` contract, which
  pins the boundary shape early.

**Risks / follow-ups:**
- Keep the public feature taxonomy capped (ADR-0001's feature-explosion guard): the three
  data features are the only ORM features in v1.
- Mark Diesel as lower-priority in the implementation order (SeaORM → sqlx → Diesel).

## Related

- Implements ADR-0004 (pluggable data boundary).
- Resolves LLD open decision #5 (`lld/04-rust-boot-data.md`, HLD-01 open Q3/Q4).
- Supersedes: none.
