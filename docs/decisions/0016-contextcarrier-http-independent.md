# 0016. `ContextCarrier` is HTTP-independent; `HeaderMap` binding lives outside core

- **Status:** accepted
- **Date:** 2026-11-21

## Context

ADR-0006 requires `rust-boot-core` to be protocol-independent — it must not depend on
HTTP types such as `http::HeaderMap`. The LLD surfaced a tension: `ContextCarrier` needs
an HTTP binding (incoming headers via web, outgoing via http-client), which could be
done either by (a) a feature-gated `http` dependency in core, or (b) keeping the binding
outside core.

Option (a) works mechanically but leaks HTTP types into core's public surface under a
feature flag, weakening the protocol independence that lets the same carrier serve
HTTP, Kafka, and background jobs (ADR-0006 §1, §7).

## Decision

**`rust-boot-core` stays HTTP-free. The `HeaderMap` → `ContextCarrier` binding is
provided in the crates that already depend on `http` (`rust-boot-web` for incoming,
`rust-boot-http-client` for outgoing). No `http` dependency in core.**

- Core defines only the protocol-independent traits:
  ```rust
  pub trait ContextCarrier {
      fn get(&self, key: &str) -> Option<&str>;
      fn set(&mut self, key: &str, value: String);
  }
  pub trait ContextPropagator: Send + Sync {
      fn inject(&self, ctx: &RequestContext, carrier: &mut dyn ContextCarrier);
      fn extract(&self, carrier: &dyn ContextCarrier) -> Result<RequestContext, BootError>;
  }
  ```
- `rust-boot-web` and `rust-boot-http-client` each provide `impl ContextCarrier for
  http::HeaderMap` (a handful of lines) where `http` is already a dependency. The
  duplication is trivial and deliberate.
- Kafka (v2, `rust-boot-messaging`) will provide its own `ContextCarrier` over message
  headers using the same trait — proving the value of keeping core clean.

## Amendment (2026-11-25, implementation): the bindings ship as newtypes

The literal "each provides `impl ContextCarrier for http::HeaderMap`" is an
orphan-rule violation from inside those crates: `ContextCarrier` is a
`rust-boot-core` trait (foreign to web/http-client) and `HeaderMap` is a
`http` type (foreign to both). A direct impl could only live in core, which
this ADR forbids. The shipped form keeps the decision's intent — core stays
HTTP-free, bindings live with the HTTP crates — as two newtypes:

- `rust_boot_web::HeaderMapCarrier<'a>(&'a HeaderMap)` — inbound, read-only
  (`set` is a deliberate no-op);
- `rust_boot_http_client::HeaderMapCarrier<'a>(&'a mut HeaderMap)` —
  outbound, writable.

The newtypes also make the inbound/outbound borrow asymmetry explicit in the
types. Behavioral parity (the Risks section below) is pinned by a
cross-binding test in the http-client suite. No change to the decision:
core still has no `http` dependency (verified: `rust-boot-core` does not
list `http`).

## Consequences

**Easier:**
- Core remains genuinely protocol-agnostic; the carrier abstraction serves HTTP, Kafka,
  and tasks uniformly.
- No feature-gated `http` surface in core's public API.

**Harder / trade-offs:**
- The `HeaderMap` impl is duplicated in `web` and `http-client` (a few lines each);
  acceptable, and avoids a synthetic shared `rust-boot-http` utility crate.

**Risks / follow-ups:**
- Keep the two `HeaderMap` impls behaviorally identical (same key normalization and
  value semantics); add a shared test if drift becomes a concern.

## Related

- Implements ADR-0006 §1/§7 (protocol-independent carrier).
- Resolves LLD open decision #4 (`lld/07-rust-boot-http-client.md`, HLD-04 open Q1).
- Supersedes: none.
