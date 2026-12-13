# 0013. `SecretString` via the `secrecy` crate

- **Status:** accepted
- **Date:** 2026-11-21

## Context

`SecurityContext.authorization` holds a bearer token (ADR-0006 §2). The type must make
accidental logging/leaking hard: redacted `Debug`/`Display`, zeroization on drop, and
explicit opt-in access. Two options: use the `secrecy` crate, or write an internal
wrapper.

An internal wrapper is the classic "harmless-looking but security-critical" NIH trap:
zeroization, constant-time comparison, redacted debug, and preventing `Clone`/`Serialize`
leaks are all easy to get subtly wrong.

## Decision

**Use the `secrecy` crate for all secret-bearing values (e.g.
`SecurityContext.authorization: Option<SecretString>`). No internal secret wrapper.**

- `SecretString` redacts in `Debug`/`Display` (`[REDACTED]`), zeroizes on drop, and
  exposes the value only through `ExposeSecret`.
- It deliberately does not implement `Clone` (secrets are not copied) — compatible with
  the immutable `Arc<RequestContext>` model, where the value is held once.
- **serde caveat:** `secrecy`'s serde support is opt-in; rust-boot must wire it
  explicitly (redacted or `serialize_with`) so secrets never land in logs, config dumps,
  or the actuator `env`/`beans` endpoints (HLD-03 §5.2 already requires redaction).

## Consequences

**Easier:**
- Audit-tested redaction + zeroization from the RustCrypto/rustsec ecosystem.
- Explicit `ExposeSecret` access makes secret usage auditable at review time.

**Harder / trade-offs:**
- One small dependency added to `rust-boot-core`.
- `!Clone` means any code that needs to pass the token must borrow or re-expose
  deliberately — a feature, but it shapes the `SecurityContext` API.

**Risks / follow-ups:**
- Never derive `Serialize`/`PartialEq`/`Clone` on `SecurityContext`; keep
  `SecretString` opaque at every boundary (HTTP client, middleware, observability).
- Add a lint/CI check that `SecurityContext` is never logged or serialized.

## Related

- Implements ADR-0006 §2 (typed `SecurityContext` with `SecretString`).
- Supports HLD-03 §5.2 (redaction in actuator/error paths).
- Resolves open question #7 in `hld/04-context-propagation.md`.
- Supersedes: none.

## Implementation note (2026-11-26, Increment 9): two factual corrections

Discovered while building the bearer extractors, verified against the
pinned crate versions:

1. **`SecretString` is `Clone`.** The Consequences above ("`!Clone` means
   any code that needs to pass the token must borrow…") and the Context
   claim ("it deliberately does not implement `Clone`") are **wrong about
   secrecy 0.10**, which implements `Clone for SecretString` (via
   `CloneableSecret`). The real leak surface the ADR cares about is
   *serialization* and *Display/Debug*, and those **are** correctly
   blocked/redacted by default: `Serialize` requires the `SerializableSecret`
   marker, which `str` does not implement (compile error), and `Debug`/
   `Display` render `[REDACTED]`. So the ADR's *intent* (secrets can't
   silently leak) holds — just not via the non-Clone mechanism. The
   "leak discipline is redaction, not non-clonability" framing is now in
   the README risks section.
2. **`SecurityContext` does not derive `Serialize`/`PartialEq`** — confirmed
   true (it derives `Debug` only, and `Debug` redacts through the inner
   `SecretString`). The CI-lint follow-up (Risks #1) that "SecurityContext
   is never serialized" is enforced structurally: no `Serialize` impl exists
   and the marker-trait gate blocks adding one casually. The dedicated
   dylint/semgrep scan remains a nice-to-have, not a gap (Increment 8/9).

Consumers shipped in Increment 9 (`rust-boot-security`: `Bearer`,
`RequireAuth`, `CurrentUser`) — scope bounded by HLD-01 N5 (extraction,
no validation). No change to this ADR's decision (use `secrecy`); only the
Clone rationale was inaccurate.
