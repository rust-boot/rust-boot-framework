# 0003. Dependency injection is resolved at compile time

- **Status:** accepted
- **Date:** 2026-11-21

## Context

Spring's IoC container builds the object graph at runtime: it scans the
classpath, registers beans, resolves dependencies, and tolerates cycles via a
three-level cache of early references.

Rust has no runtime reflection, and its ownership model makes shared mutable
singletons and cycles fundamentally harder. Two paths exist for a DI container:

- **Greenfield compile-time registry** — components are registered via a
  proc-macro attribute, discovered at compile time (via a distributed static
  registry such as `inventory`/`linkme`), and the dependency graph is validated
  when the binary is built: missing beans and cycles become compile errors.
- **Build on `shaku`** — an existing runtime DI crate (module-based,
  `Box<dyn Trait>` provider resolution). Less to build, but runtime-oriented:
  resolution happens at startup, and it leans on trait objects and runtime
  checking rather than compile-time guarantees.

This decision is tightly coupled to ADR-0001 (compile-time philosophy): a
runtime registry would contradict it, while a compile-time container reinforces
it.

## Decision

**Build a greenfield compile-time DI registry. Do not build on `shaku`.**

Concretely:

1. Components are declared with a proc-macro attribute (e.g. `#[component]` on
   a `struct`/`impl`), which registers a descriptor in a distributed compile-time
   registry (`inventory`/`linkme`-style).
2. The dependency graph is assembled and validated at compile time:
   - a missing dependency is a build error naming the component and its provider;
   - a cycle is a build error (Rust ownership cannot express cyclic singletons).
3. Resolution produces concrete typed wiring (constructor injection), not
   `Box<dyn Trait>` indirection in the common path. `dyn Trait` remains
   available only where the developer explicitly opts into dynamic dispatch —
   implemented by the ADR-0019 `register_dyn`/`get_dyn` trait-object seam.
4. Scope semantics (singleton vs prototype-equivalent) are expressed in the
   macro (`#[component(singleton)]` default; other lifetimes via explicit
   factories) and enforced by the generated code.

## Consequences

**Easier:**
- Missing-bean and cycle errors surface at build time with precise diagnostics,
  consistent with ADR-0001.
- No startup cost; the container is resolved into plain constructor calls.
- Monomorphized wiring is type-safe and fast, aligning with the Rust way.

**Harder / trade-offs:**
- We own and maintain a non-trivial proc-macro + registry pipeline (codegen
  correctness, incremental-build behavior, diagnostics quality) that `shaku`
  would otherwise provide.
- Late-bound / dynamic registration (beans selected purely at runtime) is
  impossible by design — acceptable per ADR-0001, but must be stated clearly.
- Conditional wiring (e.g. "only if feature X is on") must be expressed through
  `#[cfg(feature = "...")]` on components, coupling the DI registry to the
  feature model from ADR-0001.

**Risks / follow-ups:**
- Distributed static-registry crates (`inventory`/`linkme`) have known edge
  cases (linking, linker-plugin support, doc tests). Evaluate `inventory` vs
  `linkme` in the LLD and record the choice in a follow-up ADR.
- Define scope/ownership rules (how singleton shared state is handled — see
  `docs/analysis/03-rust-translation-challenges.md` challenge 3) before
  implementation.

## Related

- Reinforces ADR-0001 (compile-time auto-configuration) and ADR-0002 (guard-first
  transactions).
- Resolves open question #3 in `docs/analysis/03-rust-translation-challenges.md`.
- Supersedes: none.
