# 0018. `#[transactional]` body-rewrite macro is built in v1 (experimental)

- **Status:** accepted
- **Date:** 2026-11-21

## Context

ADR-0002 made `#[transactional]` an experimental, opt-in convenience layer; ADR-0009
ruled that its only sound implementation is **body-rewriting** (the transaction guard is
a local variable the borrow checker owns; `&mut tx` is threaded to participating calls),
not a task-local ambient executor. The remaining question was *priority/scope*: build it
in v1, or defer it behind the supported guard.

## Decision

**Build the `#[transactional]` body-rewrite macro in v1, behind the
`experimental-transactional` feature (still experimental, no semver guarantee).**

The macro targets the `TxState<Tx>` guard (ADR-0015) and uses two marking attributes:

- **`#[tx_source]`** — marks the parameter (or an accessible field/component) that
  provides the `DataAccess` source from which the transaction begins.
- **`#[participates]`** — marks inner async functions that accept an injected
  transaction executor; the macro rewrites calls to them to thread the guard's
  `&mut tx`.

```rust
#[transactional]
async fn place_order(#[tx_source] pool: &PgPool, req: OrderRequest) -> Result<Order, AppError> {
    let order = order_repo.save(req).await?;          // #[participates] — &mut tx injected
    inventory_repo.decrement(req.items).await?;       // #[participates] — &mut tx injected
    Ok(order)
}
// expands conceptually to:
//   let mut tx = TxState::new(pool.begin().await?);
//   run body with &mut tx threaded into #[participates] calls
//   Ok(v)  => tx.commit().await? then Ok(v)
//   Err(e) => tx.rollback().await (best-effort) then Err(e)
//   panic  => TxState::Drop rolls back during unwind (no catch_unwind)
```

**Contract (what the macro guarantees, per ADR-0009):**
- The guard is a **local `TxState<Tx>`**; `&mut tx` is threaded only into
  `#[participates]`-marked calls. Calls to non-marked functions are untouched.
- **Refusal rule:** if the body contains constructs the macro cannot soundly rewrite
  (an unmanaged `tokio::spawn` of a `#[participates]` call, `select!` over
  participating calls), it **fails to compile** with a clear message rather than
  silently mis-threading.
- **Rollback-on-panic:** RAII — `TxState::Drop` rolls back if still Active during unwind;
  no `catch_unwind`, no silent commit.

## Consequences

**Easier:**
- Spring-like `@Transactional` ergonomics are available in v1 (opt-in), over the same
  guard every path already uses.
- One macro, one `TxState` shape (ADR-0015), no ambient-state machinery.

**Harder / trade-offs:**
- The macro is a real proc-macro effort: `#[participates]` call rewriting and the
  refusal/error diagnostics are the hard parts, and the quality of those diagnostics is
  the primary DX risk.
- Experimental status (ADR-0002) is retained: feature-gated, unstable, no semver promise.

**Risks / follow-ups:**
- Define the exact refusal-diagnostic behavior (which constructs are rejected and with
  what message) before implementation.
- Ship guard-based docs/examples as the default; the macro is documented as experimental.

**Implementation status (increment 13 audit, 2026-11-28):** **not built.** The
`experimental-transactional` feature is declared in `rust-boot-macros` and mapped
by the umbrella, but nothing is gated on it and `#[transactional]` does not exist
in the macro crate — the flag is currently a no-op. Deferred to increment **6b**
together with the rest of the macro pass (`#[sea_repository]`, `#[finders]`), and
the "define the exact refusal-diagnostic behavior" follow-up above is still open
and belongs to that work. Guard-based transactions (ADR-0015 `TxState`) are the
shipped and documented API; no example or doc currently uses the macro.
The decision itself stands unchanged — when the macro lands it lands experimental.

## Related

- Implements ADR-0002 and ADR-0009 (body-rewriting), over ADR-0015 (`TxState`).
- Resolves LLD open decision #3 (`lld/04-rust-boot-data.md`).
- Supersedes: none.
