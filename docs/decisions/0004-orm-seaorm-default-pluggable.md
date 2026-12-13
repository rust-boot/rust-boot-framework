# 0004. ORM: SeaORM as default, with a pluggable data-access abstraction

- **Status:** accepted
- **Date:** 2026-11-21

## Context

Spring Data JPA provides entity mapping, repositories with query derivation,
transactions, and caching on top of Hibernate. A Rust framework must choose a
default persistence stack while letting developers who prefer something else
(e.g. raw `sqlx`, `Diesel`, `rbatis`) not be forced out of the framework.

The main candidates:

- **SeaORM** — entity model + query builder, builds on `sqlx` underneath,
  closest to the JPA entity/repository mental model, aligns with `loco-rs`.
- **sqlx** — compile-time-checked SQL, full control, but no entity/repository
  abstraction out of the box; more boilerplate for CRUD.
- **Diesel** — synchronous-first, strong type-safe query DSL, weaker async story.

## Decision

**SeaORM is the default and fully-supported data layer. The framework exposes a
pluggable data-access abstraction so developers can override it with another
implementation (`sqlx`, `Diesel`, custom) without leaving rust-boot.**

Concretely:

1. **Default:** `rust-boot-data` ships a SeaORM integration as the
   first-class path — entities, async repositories, and transaction guards
   (consistent with ADR-0002) are provided out of the box behind a Cargo feature
   (e.g. `data-seaorm`), following the compile-time starter model of ADR-0001.
2. **Override:** the framework defines a narrow, async-friendly data-access
   trait boundary (connection/pool acquisition + executor/tx access), not a full
   ORM abstraction. A developer's chosen ORM plugs in by implementing this trait;
   everything above it (transactions, repositories, observability) stays
   consistent.
3. **Default does not mean locked:** because SeaORM itself is built on `sqlx`,
   the escape hatch to raw `sqlx` is always one trait-implementation away, and
   SeaORM's `DatabaseConnection`/`Transaction` types already satisfy the
   executor boundary.
4. Feature flags express the choice at compile time (e.g. `data-seaorm`,
   `data-sqlx`, `data-diesel`), so unused stacks are not compiled in — consistent
   with ADR-0001 and ADR-0003.

## Consequences

**Easier:**
- Out-of-the-box ergonomics comparable to Spring Data JPA for the common case.
- Developers with strong `sqlx`/`Diesel` preferences are not forced out; the
  framework's transaction/repository/observability layers are reusable.
- Compile-time feature selection means only the chosen stack is built.

**Harder / trade-offs:**
- A trait boundary adds a small layer of indirection and design cost; the
  abstraction must stay *narrow* (pool + executor/tx) to avoid becoming a
  leaky, half-baked ORM abstraction.
- Query-derivation ergonomics (Spring Data JPA's `findByEmail(...)`) are
  SeaORM-specific; supporting parity across pluggable ORMs is out of scope for
  the abstraction. Each integration owns its own ergonomic sugar.
- Diesel is synchronous-first; its integration is a lower priority and may not
  reach parity with the async default.

**Risks / follow-ups:**
- Define the exact data-access trait boundary in the LLD
  (`docs/lld/04-rust-boot-data.md`) before implementation; guard against the
  abstraction growing beyond pool + executor/tx.
- Document the SeaORM→sqlx escape hatch explicitly so "override" is a real,
  low-friction path, not a marketing claim.

## Related

- Depends on ADR-0002 (guard-based transactions) and ADR-0001 (compile-time
  feature selection).
- Resolves open question #4 in `docs/analysis/03-rust-translation-challenges.md`.
- Supersedes: none.
