# Security enhancement (issue #7) — phased plan and doc-gap ledger

> Source: <https://github.com/rust-boot/rust-boot-framework/issues/7>
> Branch: `feature/7-security-enhancement`
> Status: **in progress** — session cookie authentication + CSRF shipped (ADR-0022);
> Phase 1 code (security headers, declarative CORS, audit events) shipped with
> ADR-0023/0024; Phase 3/4 items and OIDC remain backlog.

## What is already in the tree

| Item | Code | Docs |
|---|---|---|
| JWT verification, roles/scopes, `#[pre_authorize]`, JWKS TTL + unknown-`kid` refresh | shipped (ADR-0020) | ADR-0020, LLD-09 §4, HLD-03 §2.2 |
| Verified claims on `Principal` + claim log redaction | shipped 2026-12-21 | ADR-0020 amendment, LLD-09 §4.2 |
| Browser session authentication (`SessionStore`, opaque cookie, rotation) | shipped 2026-12-22 (`session`) | **ADR-0022**, LLD-09 §8, HLD-03 §2.2 |
| CSRF double-submit guard | shipped 2026-12-22 (`session`) | **ADR-0022**, LLD-09 §8.3, LLD-03 §3 |
| Security headers + declarative CORS | shipped 2026-12-22 (`rust-boot-web::harden_router`) | **ADR-0023**, LLD-03 §3/§7, HLD-03 §2 |
| Structured security audit events | shipped 2026-12-22 (`rust-boot-security::audit`) | **ADR-0024**, LLD-08, LLD-09 |
| `TestRequest::cookie` / `.csrf` harness helpers | shipped 2026-12-22 | HLD-03 §6.1 |
| End-to-end sample | `examples/session-demo` | ADR-0022 implementation note |

## ADR numbering and the logical ADR map

`0021` is **log-format patterns** (accepted), not session auth; `0022` is session +
CSRF. The issue's suggested `ADR-0021/0022/0023` numbers are therefore shifted.

Numbers are assigned when an ADR is actually written (creation order), so the map
below is a grouping, not a reservation. Two rules keep the set small:

- one ADR per **decision**, not per backlog row;
- a change that only extends an accepted decision **amends** that ADR (multi-issuer
  JWT → ADR-0020 amendment) instead of minting a new number.

| Logical decision | Proposed ADR | Covers | Relationship | Write when |
|---|---|---|---|---|
| Web hardening defaults | `0023` (written) | Phase 1: `SecurityHeadersLayer` + CORS policy | Complements ADR-0005 (web substrate) and ADR-0012 (secure defaults) | Before merging the already-shipped Phase 1 code |
| Security audit event contract | `0024` (written) | Phase 1: structured audit events | Uses ADR-0006 context ids and ADR-0013 redaction discipline | Together with the web-hardening ADR |
| OIDC relying-party login | new, `0032` | Phase 2: discovery, code + PKCE, state/nonce, logout, session/OIDC auto-configuration | Builds on ADR-0022; clarifies HLD-01 N5 | When OIDC design starts |
| Session store persistence | **amend `0022`** (preferred) or new ADR | Phase 2: SQLx/SeaORM store | `0022 §1` already owns the `SessionStore` seam | Only if a store ships in-tree; app-provided stores need no ADR |
| Multi-scheme authentication | new, `0033` | Phase 3: `CompositeAuthenticator` + `ApiKeyAuthenticator` | Extends ADR-0020 (`Authenticator` seam), ADR-0019 (`register_dyn`), ADR-0013 (hashed keys are secrets) | When the chain is designed |
| Multi-issuer JWT | **amend `0020`** | Phase 3: per-issuer key sources | Changes ADR-0020's "exactly one key source" constraint | With the implementation |
| Remote token strategies | new, `0034` | Phase 4: introspection (RFC 7662) + DPoP (RFC 9449) | Uses ADR-0006 HTTP client, ADR-0013 secrets, ADR-0020 token shape | When either lands |
| Resource-level authorization | new, `0035` | Phase 4: typed `ResourceAuthorizer` (BOLA) | Builds on ADR-0020; closes LLD-06's open row; HLD-01 N6 cross-ref | When row/entity guards are designed |

> **Renumbered 2026-12-23 (twice):** ADR-0025 (incoming request deadline),
> ADR-0026 (named HTTP clients) and ADR-0027 (TLS material for named clients)
> were written first.
> **Renumbered again 2026-12-25:** ADR-0028/0029 are the cache ADRs and
> ADR-0030 is secret management (ADR-0030-secret-manager-secret-vault.md).
> **Renumbered 2026-12-25 (again):** ADR-0031 is now messaging broker adapters
> (ADR-0031-messaging-broker-adapters.md), so the provisional numbers here
> shifted to OIDC `0032`, multi-scheme `0033`, remote token strategies `0034`,
> resource-level authorization `0035`. They remain provisional until written.

Rationale for the groupings:

- **Headers/CORS vs audit are two ADRs**, not one: headers and CORS are response
  policy, while audit events are an observability contract (event names, fields,
  redaction) consumed by LLD-08. That answers Open Question 3 with "two".
- **OIDC owns its auto-configuration**: wiring the flow into the app graph is part
  of the same decision, not a separate policy.
- **Amendments where the decision already exists**: a persistent session store
  implements ADR-0022's seam, and multi-issuer JWT changes one constraint inside
  ADR-0020. Minting parallel ADRs would fork the source of truth.

## Phased ledger

Status vocabulary: **done**, **partial**, **backlog**. "Docs to change" is the
minimum set, not an invitation to rewrite unrelated documents.

### Phase 1 — resilience and web hardening

| Item | Code | Docs to change | Notes |
|---|---|---|---|
| JWKS unknown-`kid` refresh (rate-limited, single-flight) | **done** in `JwtAuthenticator` | none (already ADR-0020 §3, LLD-09 §4.3) | Covered by `tests/jwks_http.rs` (unknown `kid` → 401, no extra fetch inside the rate limit). |
| `SecurityHeadersLayer` auto-config | **done** (`rust-boot-web::SecurityHeadersLayer`, bound from `security.headers.*`, applied by `rust_boot_web::harden_router`) | ADR-0023, HLD-03 §2, LLD-03 §3, LLD-02 §1/§2 | Defaults: `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, HSTS 1y, `Referrer-Policy: no-referrer`, CSP `default-src 'self'`; `enabled` switch; invalid header values fail startup. |
| Declarative CORS policy | **done** (`rust-boot-web::CorsConfig`, bound from `security.cors.*`, applied by `rust_boot_web::harden_router`) | ADR-0023, HLD-03 §2, LLD-03 §3/§7, LLD-06 | LLD-03 §7 resolved secure-by-default: no origins configured ⇒ no `CorsLayer` (same-origin). `*` + `allow-credentials` is a startup error. Apply hardening last so it wraps auth layers and the actuator. |
| Structured security audit events | **done** (`rust-boot-security::audit`) | ADR-0024, LLD-08 (event contract + redaction), LLD-09 | `target: "rust_boot::security::audit"` for auth failure, 403 (`#[pre_authorize]`, `RequireAnyRole`), CSRF rejection, session create/rotate/destroy; correlation/trace ids from `RequestContext`; credentials never logged. |

### Phase 2 — session and OIDC

| Item | Code | Docs to change | Notes |
|---|---|---|---|
| Session cookie authentication + `SessionStore` | **done (in-memory)** | ADR-0022, LLD-09 §8 | SQLx/SeaORM store still backlog; the trait is the seam. |
| CSRF protection middleware | **done** | ADR-0022, LLD-09 §8.3 | Token-to-session HMAC binding is a later hardening option. |
| OIDC RP login flow (discovery, code + PKCE, state/nonce, logout) | **backlog** | new ADR (see logical ADR map), LLD-09 (rewrite §7 OIDC bullet), HLD-01 N5 clarification, HLD-03 §2, LLD-03 (route mounting), mapping table | Bridges IdP auth into `SessionManager` or a JWT. |
| Auto-configuration module for session/OIDC | **backlog** | LLD-02 §1/§2 | Session is wired explicitly in `examples/session-demo` today. |

### Phase 3 — multi-scheme and multi-tenant

| Item | Code | Docs to change | Notes |
|---|---|---|---|
| `CompositeAuthenticator` / ordered chain | **backlog** | new ADR (multi-scheme) or ADR-0020 amendment, LLD-09 | Session → JWT → API key. |
| `ApiKeyAuthenticator` (`security-apikey`) | **backlog** | same ADR, LLD-09, ADR-0013 note (hashed keys are secrets), LLD-02 | Constant-time hash verification, `SecretString` config. |
| Multi-issuer JWT | **backlog** | ADR-0020 amendment, LLD-09 §4 | "Exactly one key source" becomes per-issuer; `iss → key source` map. |

### Phase 4 — fine-grained authorization

| Item | Code | Docs to change | Notes |
|---|---|---|---|
| Typed `ResourceAuthorizer` (BOLA) | **backlog** | new ADR (resource authorization), LLD-09, LLD-06 row "row/entity-level guards" (currently *open*), HLD-01 N6 cross-ref | `register_dyn`; no SpEL. |
| OAuth2 introspection (RFC 7662) | **backlog** | ADR (token strategies), LLD-09 §7, ADR-0013 | `BootHttpClient` + `SecretString` + TTL cache. |
| DPoP (RFC 9449) | **backlog** | same ADR, LLD-09 | Validate `htm`/`htu`/`jti`/`iat` against `cnf.jkt`. |

## Cross-cutting acceptance criteria (from the issue)

- [x] Feature-gate optional dependencies (`security-session` shipped; `security-oidc`,
      `security-apikey`, `security-introspection`, `security-dpop` remain).
- [x] `BootHttpClient` never propagates inbound cookies (unchanged; ADR-0006/0012,
      LLD-07 §2; ADR-0022 §6 restates it).
- [x] `rust-boot-test` has cookie/CSRF helpers (`.session(...)` is expressed as
      `TestRequest::cookie`; store/authenticator overrides already use `replace_dyn`).
- [x] Sample: `examples/session-demo` with an in-process integration test.
- [ ] `./ci.sh` green for the full increment (run before merge).

## Open questions

1. Should the session store live in `rust-boot-security` or gain a `rust-boot-data`
   implementation? (Trait in security, implementations may live elsewhere.)
2. Split a new `LLD-10` for OIDC/multi-scheme, or keep extending `LLD-09`?
   **Decided:** keep `09` until OIDC lands, then split `LLD-10`.
3. Are security headers one shared ADR with CORS/audit, or three small ones?
   **Resolved:** two — ADR-0023 (headers + CORS) and ADR-0024 (audit); see the
   logical ADR map.
