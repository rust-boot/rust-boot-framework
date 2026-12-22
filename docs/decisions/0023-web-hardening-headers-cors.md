# 0023. Web hardening defaults: security response headers and declarative CORS

- **Status:** accepted
- **Date:** 2026-12-22
- **Builds on:** ADR-0005 (axum + tower + tokio is the web substrate), ADR-0012 (secure-by-default propagation policy).
- **Uses:** `tower-http::cors::CorsLayer`, `rust-boot-core` configuration (`Config::extract_prefix`).
- **Closes:** LLD-03 §7's open CORS default question.

## Context

Two browser-facing policies were missing from the web layer:

1. **Security response headers.** Every production HTTP app needs `X-Content-Type-Options`, a
   framing policy, HSTS, `Referrer-Policy`, and a CSP. Hand-rolling them per app repeats the
   same mistakes (typos that silently disable a header, headers set on success responses but
   not on errors, handlers that overwrite a policy).
2. **CORS.** The only CORS in the tree was a hand-written `CorsLayer` in
   `examples/sample-rust-boot`, built from an app-specific comma-separated string. LLD-03 §7
   still asked whether the framework default should be permissive or config-driven.

Both decisions interact with *where* the policy is applied. Axum's `Router::layer` wraps the
routes it is applied to immediately, and a later `route_layer` wraps **outside** that. The
sample applied `route_layer(require_authenticated)` after `build_root_router`, so a layer
installed inside `build_root_router` sat *inside* authentication: 401 responses had no
headers, and CORS preflights were authenticated instead of short-circuited.

A second failure mode showed up in the sample: config structs bound through the `#[config]`
`linkme` slice can be dropped from a downstream binary's link (the same CGU-collection
problem ADR-0007's anchor pattern exists for). CORS and headers silently disappeared while
the unit tests in `rust-boot-web` passed, because that test binary links the crate directly.

## Decision

### 1. Secure by default, opt out by config

`security.headers.*` (defaults in parentheses):

| Key | Default | Effect |
|---|---|---|
| `enabled` | `true` | master switch |
| `x-content-type-options` | `true` | `X-Content-Type-Options: nosniff` |
| `frame-options` | `deny` | `deny` \| `same-origin` \| `disabled` → `X-Frame-Options` |
| `referrer-policy` | `no-referrer` | `null`/empty disables |
| `hsts.enabled` | `true` | `Strict-Transport-Security` |
| `hsts.max-age-secs` | `31536000` | one year |
| `hsts.include-subdomains` / `hsts.preload` | `false` | appended directives |
| `content-security-policy` | `default-src 'self'` | `null`/empty disables |

HSTS is emitted by default even over plain HTTP: browsers ignore it on non-TLS origins, and
the alternative (silently missing on the deployment that needs it) is worse.

`security.cors.*` (defaults in parentheses):

| Key | Default | Effect |
|---|---|---|
| `enabled` | `true` | master switch |
| `allowed-origins` | **empty** | explicit origins, or `*`; empty ⇒ **no CORS layer** (same-origin) |
| `allowed-methods` | `GET, POST, PUT, PATCH, DELETE, OPTIONS` | preflight methods |
| `allowed-headers` | `authorization, content-type, accept` | preflight headers |
| `exposed-headers` | `www-authenticate` | response headers visible to scripts |
| `allow-credentials` | `false` | opt in to cookies/authorization cross-origin |
| `max-age-secs` | `3600` | preflight cache |

The CORS default is **same-origin**, not permissive: an origin list is an explicit statement
that another site may call this API. This resolves LLD-03 §7.

### 2. Config is read from the merged `Config`, not a `linkme` config component

`SecurityHeadersConfig::from_config` / `CorsConfig::from_config` call
`Config::extract_prefix`. They are plain serde structs with `deny_unknown_fields` and
`#[serde(default)]`: an absent section is all defaults, a typo aborts startup.

Why not `#[config]` components? A downstream binary may not load the object file that
carries the descriptor, so `ctx.get::<CorsConfig>()` can be `None` even though the section is
present. Web hardening silently disappearing is exactly the wrong failure mode; extracting
from the merged config is link-independent.

### 3. Hardening is one explicit final layer, not part of `build_root_router`

```rust
let app = Router::new().merge(api).nest("/actuator", actuator);
rust_boot_web::harden_router(app, ctx.config())      // last
```

`harden_router` applies CORS (when configured) and then the security headers, outermost. It
must be called **after** authentication/route layers and after all routers are merged. Baking
it into `build_root_router` was rejected: any app that wraps the returned router (the normal
case for auth middleware) would put its own layers outside hardening.

### 4. Headers are authoritative

The header layer *inserts* (overwrites) its headers on every response. A handler cannot
weaken a configured policy by setting the same header. CORS is delegated to
`tower-http::cors::CorsLayer` (it owns preflight short-circuiting and `Vary` handling).

### 5. Invalid policy is a startup error

`WebError::InvalidConfig { section, message }` covers: header values that are not valid
`HeaderValue`s, origins that are not `scheme://host[:port]` (or `null`), invalid methods or
header names, `*` combined with `allow-credentials`, and `*` combined with explicit origins.
Nothing panics at request time.

## Reference configuration

```yaml
security:
  headers:
    enabled: true
    frame-options: deny
    hsts:
      max-age-secs: 31536000
    content-security-policy: "default-src 'self'"
  cors:
    allowed-origins:
      - "https://app.example.com"
    allow-credentials: true
```

## Alternatives considered

- **Permissive CORS by default.** Rejected: with credentials it is unsafe, and without
  credentials it still advertises access the server may not intend. Same-origin is the
  browser default and the honest default.
- **One combined layer for headers + CORS.** Rejected: `tower-http` already owns CORS
  (including preflight semantics); re-implementing it to share a struct would be strictly
  worse. The two are composed by `harden_router`.
- **`#[config]` components for both sections.** Rejected for the linker reason above.
- **Apply hardening inside `build_root_router`.** Rejected: layer ordering (see Context).
- **CSP off by default.** Rejected: `default-src 'self'` is a safe baseline for JSON APIs and
  a useful speed bump; server-rendered UIs must relax it explicitly, which is a visible
  decision rather than an accident.
- **A framework `CorsLayer` re-export only.** Rejected: config binding and validation are
  the value; users can still drop to `tower_http` for exotic policies.

## Consequences

**Easier:**
- Apps get the OWASP baseline and a validated CORS policy from configuration.
- The policy covers error responses, 401/403s, preflights, the 404 fallback, and the
  actuator when hardening is applied last.
- Tests can build a router with a config overlay and assert headers/`Access-Control-*`.

**Harder / trade-offs:**
- `harden_router` is an explicit call: an app that forgets it gets no hardening (it is not
  hidden inside `build_root_router`).
- The default CSP can break inline scripts / third-party embeds; it is configurable.
- CORS is browser policy, not authorization: the server must still check the caller.
- Two config surfaces (`security.headers`, `security.cors`) to document.

**Normative rules (do not regress):**
1. Never reflect an arbitrary `Origin` when credentials are enabled.
2. `*` + credentials is a startup error, never a runtime panic.
3. No configured origins ⇒ no CORS headers.
4. Security headers overwrite handler-set values; the operator's policy wins.
5. Hardening is applied last, outermost.
6. Origins, methods, and header names are validated at startup.

## Related

- ADR-0005: axum/tower substrate (layers, `Router`).
- ADR-0012: secure-by-default propagation; this ADR applies the same posture to responses.
- LLD-03 §3/§7 (layer stack, CORS default), HLD-03 §2, LLD-02 §1/§2.
- ADR-0024: the audit event contract that consumes the same `security.*` config namespace.

## Implementation note (2026-12-22)

Shipped in `rust-boot-web`:

- `src/security_headers.rs` — `SecurityHeadersConfig`, `FrameOptions`, `HstsConfig`,
  `SecurityHeadersLayer`/`SecurityHeadersService`.
- `src/cors.rs` — `CorsConfig` (validated `CorsLayer` construction).
- `src/hardening.rs` — `harden_router` (apply last).
- `src/error.rs` — `WebError::InvalidConfig`.
- Sample: `examples/sample-rust-boot` switched from its hand-written `CorsLayer` and
  `app.cors_allowed_origins` to `security.cors.*` + `harden_router`; integration tests cover
  the preflight and a foreign origin.
- Tests: `rust-boot-web` unit tests per module plus `hardening.rs` ordering tests.
