# 0002. Transactions: explicit guard (supported) + `#[transactional]` macro (experimental)

- **Status:** accepted
- **Date:** 2026-11-21

## Context

Spring's `@Transactional` gives declarative transaction semantics: a proxy wraps
the method, opens a transaction, and commits/rolls back automatically. On the
JVM this works because of (1) dynamic proxy interception, (2) a thread-bound
ambient transaction, and (3) a synchronous call stack.

In Rust none of those hold. With async + `sqlx`/`SeaORM`, a transaction is a
*borrowed connection* (`let tx = pool.begin().await?`) that cannot be stashed
ambiently and cannot be held across `.await`. The developer therefore either
(a) threads `&mut tx`/`Executor` explicitly through every participating call, or
(b) relies on a proc-macro to hide that plumbing. Each approach has a different
cost profile (see
`docs/analysis/03-rust-translation-challenges.md`, challenge 4).

The decision: which is the *supported* developer-facing API?

## Decision

**Provide both. The explicit guard type is the primary, fully-supported API;
the `#[transactional]` macro ships as an experimental, opt-in convenience layer
flagged as unstable.**

Concretely:

1. **Explicit guard (supported).** A transaction guard type (wrapping
   `sqlx`/`SeaORM` transactions) is the first-class API:
   ```rust
   async fn place_order(pool: &PgPool, req: OrderRequest) -> Result<Order> {
       let mut tx = pool.begin().await?;
       let order = save_order(&mut tx, req.to_order()).await?;
       decrement_inventory(&mut tx, req.items()).await?;
       tx.commit().await?;          // Drop ⇒ rollback on early return
       Ok(order)
   }
   ```
   RAII rollback on `Drop`, borrow-checker-enforced scope, fully transparent,
   zero metaprogramming risk. This is the foundation everything else builds on.

2. **`#[transactional]` macro (experimental).** An attribute proc-macro that
   opens/commits/rolls back around an async fn body, made available behind a
   feature flag (e.g. `experimental-transactional`) and documented as unstable
   with no semver-compatibility guarantee:
   ```rust
   #[transactional]
   async fn place_order(pool: &PgPool, req: OrderRequest) -> Result<Order> {
       save_order(req.to_order()).await?;
       decrement_inventory(req.items()).await?;
       Ok(order)
   }
   ```
   Developers may opt in; they accept the async-safety caveats (see below).

## Consequences

**Easier:**
- The guard type is simple, sound, and reuses `sqlx`/`SeaORM` semantics directly
  — low build risk, easy to document and test.
- The macro can evolve independently (experimental) without destabilizing the
  supported API.

**Harder / trade-offs:**
- The experimental macro carries real async-safety hazards: ambient transaction
  via task-local can escape across `spawn` boundaries (a transaction outliving
  its commit), and `panic`/`?` interplay must be specified precisely. Its
  soundness story must be documented as best-effort.
- Two transaction idioms coexist, so docs and examples must always present the
  guard form as the default and the macro as explicitly experimental.
- The macro, if it uses a task-local ambient executor, must panic (or refuse to
  compile) on escaping `.await`/`spawn` rather than silently misbehave.

**Risks / follow-ups:**
- Define the macro's exact soundness contract (task-local + panic-on-escape rule)
  before any implementation work; if it cannot be made sound, keep it permanently
  experimental or drop it.
- Guard against the experimental API leaking into the stable public surface.

## Related

- Resolves open question #2 in `docs/analysis/03-rust-translation-challenges.md`.
- Depends on ADR-0001 (compile-time philosophy) only insofar as the macro is
  feature-gated.
- Supersedes: none.
