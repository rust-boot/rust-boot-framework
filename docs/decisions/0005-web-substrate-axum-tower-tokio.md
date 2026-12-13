# 0005. Web substrate: axum + tower + tokio (commit, do not abstract)

- **Status:** accepted
- **Date:** 2026-11-21

## Context

A Spring Boot-like web layer needs HTTP routing, request handling, middleware,
extractors, and async concurrency. Two paths exist:

- **Abstract over a web framework** — define rust-boot's own router/handler
  traits and support multiple backends (axum, actix-web, etc.). Maximizes
  flexibility but multiplies surface area, dilutes ecosystem reuse, and fights
  the compile-time philosophy.
- **Commit to one stack** — build directly on `axum` (routing, extractors,
  handlers) + `tower` (middleware/layer model) + `tokio` (async runtime), and
  integrate rust-boot's value-add *into* that stack rather than beside it.

## Decision

**Commit to `axum` + `tower` + `tokio` as the web substrate. Do not abstract
over multiple web frameworks.**

Concretely:

1. **`tokio`** is the async runtime; rust-boot targets tokio only (no
   runtime-agnostic abstractions).
2. **`axum`** provides routing, handler signature ergonomics, and extractors.
   rust-boot's DI container (ADR-0003) integrates with axum extractors so
   components are injected into handlers via the established `FromRequestParts`
   / `FromRequest` extension mechanism rather than a parallel system.
3. **`tower`** provides the middleware/layer model. rust-boot's cross-cutting
   concerns (logging, tracing, metrics, error mapping, the `@ControllerAdvice`-
   equivalent) are expressed as tower layers/middleware, reusing the existing
   ecosystem (`tower-http`, `tower` utilities).
4. Framework-specific ergonomics (e.g. `@Controller` grouping, declarative
   route tables, guard-based transactions) are added as proc-macros and
   integration glue *on top of* axum, not as a competing runtime.

## Consequences

**Easier:**
- Reuses a mature, well-maintained ecosystem; no router/middleware re-implementation.
- Extractors give a natural, idiomatic injection point for the compile-time DI
  container.
- tower's layer model maps cleanly onto Spring's filter/interceptor/advice
  concepts.

**Harder / trade-offs:**
- Permanently coupled to axum/tower/tokio; no plan to support actix-web or other
  runtimes. This is an accepted, deliberate constraint.
- rust-boot's value proposition must be clear "above" axum (DI, auto-config,
  starters, transactions, observability) — we are not re-selling a router.
- Axum's handler model constrains how far Spring-style runtime reflection
  behavior can be emulated (acceptable per ADR-0001).

**Risks / follow-ups:**
- Track axum/tower/tokio breaking releases; the LLD must pin MSRV and version
  strategy.
- Document how `@Controller`-style grouping compiles down to axum routers in
  the LLD (`docs/lld/03-rust-boot-web.md`).

## Related

- Reinforces ADR-0001 (compile-time), ADR-0003 (DI → extractors).
- Resolves open question #5 in `docs/analysis/03-rust-translation-challenges.md`.
- Supersedes: none.
