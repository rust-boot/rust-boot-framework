# 0009. Child-task propagation via `BootTask`; `#[transactional]` drops the ambient-executor idea

- **Status:** accepted
- **Date:** 2026-11-21

## Context

ADR-0002 left the `#[transactional]` soundness question open, and ADR-0006 proposed a
single "shared task-local primitive" carrying both `RequestContext` and the ambient
transaction executor. This ADR resolves both.

The correct, idiomatic child-task propagation primitive is a `BootTask::spawn` that
captures the current `RequestContext` and tracing span before spawning, then re-enters
them in the child task:

```text
task_local! { static CURRENT_CONTEXT: Arc<RequestContext>; }
fn current_context() -> Option<Arc<RequestContext>> { CURRENT_CONTEXT.try_with(clone).ok() }

BootTask::spawn(future) =
    let ctx = current_context();
    let parent_span = tracing::Span::current();
    tokio::spawn(run_with_context(ctx, future).instrument(parent_span))
```

This is sound because `Arc<RequestContext>` is `'static`, `Send`, `Sync`, and clonable.

The `#[transactional]` ambient-executor idea is **not** sound, for three independent
reasons:

1. **Exclusive ownership + interior mutability across `.await`.** A pool-begun
   transaction (`Transaction<'static, DB>`) is owned and `'static`, so it *can* satisfy
   a task-local's storage — but it is **not `Clone`**, and `tokio::task_local`'s
   `try_with` hands out `&V` (shared), while `sqlx` queries require `&mut tx`. Getting
   `&mut` out of a task-local means `RefCell`/`Mutex`, and borrowing either **across an
   `.await`** is the classic unsound/deadlock footgun.
2. **A transaction is neither clonable nor movable across tasks.** It is a single
   `&mut` connection that must stay with the one task polling it; `BootTask` cannot
   propagate it (unlike clonable `'static` metadata).
3. **The macro cannot close the escape hatch.** It cannot reliably rewrite every
   `tokio::spawn`/`select!`/`.await` in an arbitrary body to the safe path.

## Decision

**`BootTask::spawn` is the sanctioned child-task propagation primitive for context and
metadata only. The `#[transactional]` task-local ambient-executor approach is dropped;
`#[transactional]` remains experimental and, if implemented, must use body-rewriting.**

Concretely:

1. `BootTask::spawn` (in `rust-boot-core`) captures `current_context()` and
   `tracing::Span::current()` at spawn time, then re-enters them via
   `CURRENT_CONTEXT.scope(..).instrument(parent_span)`. `current_context()` uses
   `try_with` and returns `Option`, never panicking outside scope.
2. The shared task-local primitive carries **`RequestContext` and observability
   metadata only** — correlation id, tenant id, trace span, logging fields. It does
   **not** carry transaction state.
3. `#[transactional]` stays experimental (ADR-0002). Its only permitted implementation
   is **body-rewriting**: open the guard as a local variable (borrow-checker-owned),
   thread `&mut tx` through marked participating calls, commit/rollback locally. The
   task-local ambient-executor variant is formally rejected.

## Consequences

**Easier:**
- One clean, sound propagation primitive for child tasks; no `unsafe` lifetime
  erasure anywhere.
- Clean separation: context propagation (shipped, sound) vs transaction ergonomics
  (guard now, body-rewrite macro later).

**Harder / trade-offs:**
- `#[transactional]`'s ergonomics are bounded by what body-rewriting can soundly
  thread; the full `@Transactional` "ambient transaction" convenience is not
  achievable in Rust and is explicitly out of scope.
- Rollback-on-panic semantics for the future macro must be specified before
  implementation (`Drop` runs rollback on the guard; panic + `catch_unwind` recovery is
  a footgun to document).

**Risks / follow-ups:**
- `BootTask` propagates only what is captured at spawn; code must never read context
  *during* future construction outside a scope. Documented pattern, not enforced.
- Revisit the `#[transactional]` body-rewriting design in the LLD before any code.

## Related

- Resolves ADR-0002's open question #2 (the `#[transactional]` soundness verdict).
- Refines ADR-0006's "shared task-local primitive" to context/metadata only.
- Supersedes: none.
