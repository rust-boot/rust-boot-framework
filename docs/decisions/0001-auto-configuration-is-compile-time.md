# 0001. Auto-configuration is a compile-time concern (Cargo features + `cfg`)

- **Status:** accepted
- **Date:** 2026-11-21

## Context

Spring Boot's auto-configuration (`@ConditionalOnClass`, `@ConditionalOnMissingBean`,
`@ConditionalOnProperty`, starters) is a *runtime* mechanism: it inspects the
classpath and the live bean registry, then decides what to instantiate.

Rust has neither runtime classpath inspection nor reflection. A Rust port must
therefore choose where the "what applies here?" decision is made:

- **Option A — compile-time.** Cargo `features` + `#[cfg(...)]` select which
  capability wiring is compiled in. A "starter" is a feature group; a condition
  is a `cfg` expression; "missing bean" is a proc-macro error at build time.
- **Option B — runtime registry.** All wiring ships in the binary; at startup a
  capability registry detects and enables capabilities. Closer to Spring, but
  pays runtime cost and loses compile-time guarantees.

This decision gates the entire starter/plugin architecture, the DI container
design, and the config-binding story (see
`docs/analysis/03-rust-translation-challenges.md`, challenges 1, 8, 10).

## Decision

**Embrace Rust's nature: auto-configuration is resolved at compile time via
Cargo features + `cfg`, with a thin runtime layer only for app-specific wiring.**

Concretely:

1. Coarse-grained capability selection (the "starters") maps to Cargo features,
   e.g. `features = ["web", "data-postgres", "actuator"]`.
2. Conditional inclusion of config code uses `#[cfg(feature = "...")]`. Wiring
   that does not apply is not present in the binary.
3. "Missing bean" / conflicting-configuration detection is a compile-time
   proc-macro error over the type registry, not a runtime failure.
4. A **minimal runtime registry** remains for *app-level* decisions only:
   which compiled-in capability a given deployment enables, property values,
   and the order in which configured components are constructed. Features decide
   *what code exists*; the registry decides *how existing code is wired* for
   this app.

## Consequences

**Easier:**
- Zero runtime cost for unselected capabilities; smaller binaries.
- Failures surface at build time with precise, crate-level diagnostics.
- "Starter" = a named feature group; documentation maps 1:1 to `Cargo.toml`.

**Harder / trade-offs:**
- No dynamic capability activation at runtime; the feature set is fixed at
  compile time. Deployments needing different capabilities require different
  builds.
- The condition language is bounded by what `cfg`/`cfg_attr` can express;
  richer "condition" logic (e.g. value-dependent config conditions) must be
  pushed into the runtime registry layer.
- Cross-cutting `cfg` gates can grow unwieldy without discipline; we must keep
  feature definitions centralized and documented.

**Risks / follow-ups:**
- Avoid feature-explosion: cap the public feature set and group tightly
  (ADRs will govern feature taxonomy).
- Define the exact boundary of the "thin runtime registry" in the HLD so it
  does not silently re-grow into Option B.

## Related

- Resolves open question #1 in `docs/analysis/01-spring-boot-inventory.md`.
- Supersedes: none.
