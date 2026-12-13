# 0007. Distributed registration via `linkme`

- **Status:** accepted
- **Date:** 2026-11-21

## Context

ADR-0003 mandates a compile-time DI registry: `#[component]` descriptors are
registered from across the dependency graph (app + libraries) and gathered into a
single graph at build/startup. Rust has no cross-crate global mutable registry, so
the descriptors must be collected via a **distributed slice** — a `#[used]` +
`#[link_section]` static per element, concatenated by the linker into one slice.

Two maintained crates (both by dtolnay) provide this:

- **`inventory`** — typed plugin registry (`collect!`/`submit!`/`iter::<T>`).
  Materializes the registry **eagerly at startup** via life-before-main
  constructors (`.init_array` / `__wasm_call_ctors`), one registry per type.
- **`linkme`** — constructor-free distributed slice (`#[distributed_slice]`).
  Reads the linker section **lazily on first access** and exposes it as a
  `&'static [T]`; supports multiple named slices of the same type.

ADR-0003 named this as a follow-up to resolve.

## Decision

**Use `linkme` for all distributed registration in rust-boot-core.**

Concretely:

1. `rust-boot-core` declares the distributed slices it owns (e.g. `COMPONENTS`,
   and per-category slices such as controllers, config providers, health
   indicators, auto-config modules). The `#[component]` proc macro expands to a
   `#[distributed_slice(..)]` registration of a `const`-constructible
   `ComponentDescriptor`.
2. The registry is materialized **lazily and deterministically**: core reads each
   slice once, collects it into a `Vec`/`BTreeMap`, and sorts by name to make
   wiring order deterministic (linkme/inventory ordering is unspecified).
3. Element descriptors are `&'static` and `Sync`; their constructors are `const fn`.

## Consequences

**Easier:**
- **Constructor-free** → robust in `cargo test` (test slicing, HLD-03 §6) and in
  arbitrary link scenarios; no life-before-main code to go wrong.
- **Lazy** → zero startup cost for unread slices, consistent with ADR-0001/0003.
- **Named slices** → cleanly separates component/controller/config-provider/
  health-indicator categories, and directly feeds the actuator "beans" endpoint
  (iterate slices and serialize).
- `&'static [T]` semantics give indexing/slicing/len for free.

**Harder / trade-offs:**
- Element initializers must be `const` expressions (descriptors need `const fn`
  construction — a codegen constraint).
- Doctests do **not** link the full graph, so `#[component]` in doc examples will
  not appear in the registry; docs must use `ignore`/`no_run` or the explicit
  registration path.
- Ordering is unspecified; deterministic ordering is our responsibility (sort by
  name).

**Risks / follow-ups:**
- `#[used]`/`#[link_section]` interplay with linker GC and LTO — add a CI smoke
  test that a registered component is actually reachable in a release+LTO build.
- **Direct-dependency requirement:** any crate expanding `#[component]` (i.e.
  registering into the slice) must depend on `linkme` directly — its attribute
  expansion emits `::linkme::…` paths resolved against the expanding crate's
  extern prelude, which a `rust_boot_core::__private` re-export cannot satisfy.
  One workspace-managed Cargo line; documented on the macro.
- Pin a single `linkme` version line per the workspace MSRV policy (ADR-0005).

## Related

- Resolves ADR-0003's follow-up ("evaluate `inventory` vs `linkme`").
- Supports ADR-0001 (compile-time philosophy) and ADR-0003 (compile-time DI).
- Supersedes: none.
