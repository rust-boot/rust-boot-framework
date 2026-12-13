# 0014. Graph validation: compile-time where possible, mandatory startup backstop

- **Status:** accepted
- **Date:** 2026-11-21

## Context

ADR-0003 states that missing dependencies and cycles are compile errors. That is
achievable *within a crate* (rustc type-checks generated constructor code), but **not
across crates**: `linkme` (ADR-0007) assembles the distributed component slice at
**link time**, after every proc macro has expanded. The `#[rust_boot_framework::main]` macro
therefore cannot enumerate cross-crate components at expansion time, so a dependency
that is absent in another crate cannot be turned into a `compile_error!`.

The LLD (`lld/01-rust-boot-core.md`) proposed a two-surface contract; this ADR makes it
binding and clarifies the requirement: validation should be **compile-time where the
compiler can see it**, and **must also fail at startup** as the guaranteed backstop.

## Decision

**Graph validation is two-tier:**

1. **Compile-time (best-effort, wherever the type system can see it):**
   - `#[component]` emits typed constructor code so rustc type-checks intra-crate
     constructor injection (wrong arg type / missing type in the same crate = compile error).
   - Same-crate duplicate component names are rejected by the macro via `compile_error!`.

2. **Startup (mandatory, complete, deterministic):**
   - At context build, rust-boot walks the `linkme` descriptor slice, sorted by name for
     determinism, and validates the **whole** graph — every crate, every edge.
   - It fails **fast, before side effects** (before serving, before migrations, before
     opening pool connections) with a **named, actionable error**: the component name,
     the missing dependency (or the cycle path, or the duplicate name), and the crates
     involved.
   - This pass is the single source of truth for "the graph is valid"; it catches
     everything the compile-time tier cannot, so a broken graph can never reach a
     partially-initialized state.

The startup pass is not a substitute for compile-time checking — it is the **backstop**
that makes the compile-time tier optional rather than insufficient.

## Consequences

**Easier:**
- Cross-crate missing/cycle/duplicate detection is guaranteed, deterministically, with
  precise diagnostics — the practical benefit ADR-0003 wanted, at startup instead of
  build.
- Intra-crate mistakes still fail fast at `cargo build` (fast feedback where possible).

**Harder / trade-offs:**
- Cross-crate errors surface at app startup, not `cargo build` — a deliberate,
  documented downgrade from ADR-0003's "compile error" wording, forced by linkme's
  link-time assembly.
- The startup validator must itself be deterministic and must run before any side
  effect, which constrains the bootstrap order (`lld/02-rust-boot-autoconfigure.md`).

**Risks / follow-ups:**
- Ensure the startup error is actionable (name + missing dep + crates), not a generic
  "graph invalid" message; this is the primary DX of the failure path.
- Add a CI test that a deliberately-broken cross-crate graph fails at startup with the
  expected named error (regression guard).

## Related

- Refines ADR-0003's "compile error" wording (cross-crate scope).
- Depends on ADR-0007 (linkme) and ADR-0008 (store).
- Materializes the contract in `lld/01-rust-boot-core.md`.
- Supersedes: none.
