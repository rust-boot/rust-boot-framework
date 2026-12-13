# 0020. Authentication principal + JWT verification (`Principal`, `Authenticator`, `JwtAuthenticator`)

- **Status:** accepted
- **Date:** 2026-12-13
- **Amends:** HLD-01 **N5** (clarifies that *authentication* is in scope; pointcut-style method security stays out), ADR-0013 (secret discipline applies to the HMAC key), ADR-0006 §2 (the principal is request-local, not propagated).

## Context

`rust-boot-security` shipped only the **consumer** side of a credential (ADR-0013,
increment 9, HLD-01 N5):

- `SecurityContext.authorization` holds the raw `Authorization` value;
- `Bearer` parses `Bearer <token>` into a `SecretString`;
- `RequireAuth`/`CurrentUser` prove that *a* credential is present.

Nothing turned that credential into authenticated facts. That is the honest gap
behind Spring's `@PreAuthorize("hasAnyRole('acme-user', 'acme-admin')")`: the
annotation is only the *last* step of a chain
(`filter chain → AuthenticationManager → Authentication → authorities`).
Without a verified `Authentication`-equivalent, a `hasAnyRole` predicate has
nothing to read — and a framework that let applications improvise this would
keep re-creating three recurring mistakes: trusting a client-supplied role
header, base64-decoding a JWT without verifying its signature, and conflating
401 with 403.

Two adjacent non-goals stay in force:

- **N6 (SpEL):** predicates remain Rust (`principal.has_any_role(&[…])`), not
  string expressions. A runtime policy language would be a separate, optional
  ADR (CEL is the leading candidate).
- **N5 (method-security pointcuts):** there is still no proxy interception of
  arbitrary methods. Authentication + per-handler role guards cover the real
  need; `@PreAuthorize` *pointcuts* remain out of scope.

## Decision

Add a small authentication layer to `rust-boot-security`, plus an optional JWT
implementation. Three parts:

### 1. `Principal` — the authenticated facts

```rust
pub struct Principal {
    subject: String,          // `sub`
    roles: Vec<Role>,         // from the configured roles claim
    authorities: Vec<Role>,   // from the configured scope claim
}
```

- `Role` is a validated newtype: non-empty, ≤ 128 chars, no whitespace/control
  characters. `Role::parse` strips a leading `ROLE_`/`SCOPE_`
  (case-insensitively) **once**, at the boundary, so predicates compare bare
  names (`acme-user`, `orders:read`). Comparison is case-sensitive.
- `roles` and `authorities` are separate fields, mirroring Spring's
  `hasRole`/`hasAuthority` distinction instead of relying on prefixes at the
  call site.
- `Principal` is `Clone` and holds no credential material, so it may live in
  request extensions and appear in logs. The token never enters it.

### 2. `Authenticator` — the verification seam

```rust
#[async_trait]
pub trait Authenticator: Send + Sync + 'static {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<Principal, AuthError>;
}
```

- `async_trait` is required because the trait is used as
  `Arc<dyn Authenticator>` router state.
- `AuthError` is non-exhaustive and maps **only** to 401
  (`AppError::Unauthorized`). Authorization failures (a valid principal lacking
  a role) are 403 and belong to the guard layer. Variants carry claim *names*
  (`MissingClaim("sub")`), never token bytes (ADR-0013).
- `middleware::require_authenticated` (an axum `from_fn_with_state` handler)
  authenticates once per request and inserts the principal into request
  extensions. Mount it with `route_layer`, not `layer`: unmatched routes must
  stay 404, not become 401.
- `Principal` and `RequireAnyRole<R: RoleSet>` are `FromRequestParts`
  extractors. The extractor is the typed form of
  `@PreAuthorize("hasAnyRole(...)")` for one handler; the middleware is the
  class/URL-level form. Missing authentication → 401, missing role → 403.

The principal is deliberately **not** written into `RequestContext` /
`SecurityContext`: those are propagated across boundaries (ADR-0006), and
forwarding an identity outward is a separate, explicit policy. Authentication
is derived *after* the context layer, per request.

### 3. `JwtAuthenticator` — the default implementation (feature `jwt`)

Verified with `jsonwebtoken 12` (`rust_crypto` provider; no C/CMake):

- **Algorithm allow-list before verification.** `alg` is parsed from the JOSE
  header and must be in `algorithms`; `none` is rejected explicitly with
  `UnsupportedAlgorithm`, not left to header deserialization.
- `exp`/`nbf` (with `leeway-secs`), `iss`, `aud`, and `required-claims`
  (`exp`, `nbf`, `aud`, `iss`, `sub` only) are validated by the crate.
- Claims are read only from configured claim names (`roles-claim`,
  `scope-claim`); a single string is whitespace-split (OAuth2 `scope`), an
  array is taken element-wise, null means empty. Missing **and** empty are
  distinguished: no configured claim present ⇒ 401 `MissingRoles`; present but
  empty ⇒ authenticated principal, denied later by role checks (403).
- **Key source — exactly one**, validated at startup:

  | Source | Config | Feature | Use |
  |---|---|---|---|
  | JWKS | `security.jwt.jwks-url` | `jwt-jwks` (or inject a `JwksSource`) | production, rotation |
  | Static public key | `security.jwt.public-key` (PEM) | `jwt` | simple deployments, **safe to commit** (public) |
  | HMAC secret | `security.jwt.secret` | `jwt` | tests/dev only |

  Zero or more than one source is an `JwtInitError`; the framework refuses to
  guess precedence. A static key must serve one algorithm family, and HMAC is
  rejected for `jwks-url` (JWKS carries public keys).
- **JWKS behaviour:** keys are fetched lazily, cached for `jwks-cache-ttl-secs`
  (default 3600), and refreshed on an unknown `kid` or staleness, rate-limited
  by `jwks-min-refresh-secs` (default 60, must be > 0). Stamp-before-fetch
  collapses concurrent misses into one outbound request. A token without
  `kid` is accepted only when the cached set has exactly one key; otherwise
  `MissingKeyId`. If a refresh fails but a cached key still verifies, the
  cached key wins (availability over freshness); with no usable cached key the
  result is `JwksUnavailable` (401).
- `JwtConfig::from_config(&Config)` reads `security.jwt` via
  `extract_prefix`. The section is **required** and `deny_unknown_fields` — a
  typo aborts startup (the 2026-12-12 strictness rule), and `#[serde(default)]`
  cannot silently produce a key-less authenticator.

### Reference configuration

```yaml
security:
  jwt:
    issuer: https://idp.example.com
    audience: acme-api
    algorithms: [RS256]
    roles-claim: roles
    scope-claim: scope            # optional
    leeway-secs: 60
    required-claims: [exp, sub]

    # Exactly ONE of the following three:
    jwks-url: https://idp.example.com/.well-known/jwks.json   # needs `jwt-jwks`
    # public-key: |
    #   -----BEGIN PUBLIC KEY-----
    #   ...
    #   -----END PUBLIC KEY-----
    # secret: only-for-dev-only
```

Wiring (group-level authentication, per-handler authorization):

```rust
let auth: Arc<dyn Authenticator> = Arc::new(JwtAuthenticator::from_config(&config)?);

let acme = Router::new()
    .route("/orders", get(list_orders)) // handler takes RequireAnyRole<AcmeAccess>
    .route_layer(middleware::from_fn_with_state(
        auth,
        rust_boot_security::middleware::require_authenticated,
    ));
```

Parity with the Spring annotation:

| Spring | rust-boot |
|---|---|
| `@PreAuthorize("hasAnyRole('acme-user','acme-admin')")` | `_: RequireAnyRole<AcmeAccess>` (`RoleSet::ROLES`) |
| `@PreAuthorize("hasRole('admin')")` | `principal.has_role("admin")` in a guard |
| `@PreAuthorize("#id == authentication.principal.id")` | handler/row check: `principal.subject() == id` |
| `@Secured` on a class / URL rule | `route_layer(require_authenticated)` over a router group |

## Alternatives considered

- **Ship nothing; let every app verify tokens.** Rejected: three security-critical
  defaults (verify-not-decode, alg allow-list, 401/403 split) would be
  re-implemented, usually wrong, in every app.
- **Adopt a full OAuth2/OIDC library** (`oxide-auth`, `openidconnect`). Rejected
  for v1: they bring authorization-server flows, refresh tokens, and a much
  larger surface than "verify an incoming token". A `Authenticator` impl can
  still delegate to one.
- **A SpEL/CEL policy language for the predicate.** Rejected now (N6): a typed
  Rust guard is checkable at compile time. CEL remains the candidate if
  ops-authored rules become a requirement (separate ADR).
- **Put `Principal` into `SecurityContext`.** Rejected: that context is
  propagated outbound; identity propagation is an explicit policy decision, not
  a side effect of authentication.

## Consequences

**Easier:**
- One verified principal shape for every credential type (JWT now; sessions,
  opaque tokens, IdP-specific impls via the trait).
- 401/403 discipline is structural: `AuthError` cannot produce 403, and role
  guards cannot produce 401 for an authenticated request.
- Role-name normalization happens once (`Role::parse`), eliminating the
  `hasRole("ROLE_…")` class of bug.

**Harder / trade-offs:**
- Feature-gated dependencies: `jsonwebtoken` + RSA/EC/Ed25519 (via
  `rust_crypto`) under `jwt`; `reqwest` under `jwt-jwks`. The default
  `security` feature remains extraction-only.
- No token revocation beyond `exp`: roles cached in a token are stale until it
  expires. Deployments that need immediate revocation must use short-lived
  tokens (or implement `Authenticator` with an introspection/cache step).
- JWKS introduces an outbound dependency at request time on a cold cache;
  availability is bounded by the documented stale-key fallback.
- Static keys do not rotate without a restart; JWKS is the production path.

**Normative security rules (do not regress):**
1. Verify signatures; never accept claims from an unverified token.
2. Reject `alg: none` and any algorithm outside the allow-list.
3. Never read roles from a request header/body; only from verified claims.
4. Fail closed: missing/invalid config is a startup error; any verification
   error is 401.
5. Never log or serialize the token or HMAC secret (ADR-0013;
   `mask_authorization_header` is the only sanctioned log form).
6. Keep 401 (unauthenticated) and 403 (authenticated, not permitted) distinct.
7. HS* secrets are for tests/dev; production uses asymmetric keys or JWKS.

## Related

- Amends HLD-01 N5 (authentication in scope; pointcuts still out).
- Uses ADR-0013 for the secret/credential discipline.
- Does **not** change ADR-0006: the principal is request-local, not propagated.
- Maps the Spring rows in `lld/06-mapping-table.md` (security filter chain,
  method security) and `hld/03-web-data-cross-cutting.md` §2.
- Supersedes: none.

## Implementation note (2026-12-13)

Shipped in `rust-boot-security`:

- `src/authn.rs` — `AuthError`, `Authenticator`.
- `src/principal.rs` — `Principal`, `Role`, `RoleError`.
- `src/extractors.rs` — `Principal`, `RequireAnyRole<R>`, `RoleSet`.
- `src/middleware.rs` — `require_authenticated`.
- `src/jwt.rs` — `JwtConfig`, `JwtAuthenticator`, `JwksSource`,
  `HttpJwksSource` (`jwt-jwks`).
- Tests: `tests/jwt.rs` (HS256 happy path, expiry, `alg:none`, missing vs empty
  grants, missing `sub`, wrong `iss`/`aud`, configurable claim names, static
  RSA public key bound from YAML, key-source validation), `tests/jwks_http.rs`
  (in-process JWKS endpoint, `kid` selection, single fetch for repeat requests,
  unknown-`kid` 401 without refetch).
- Umbrella features: `security-jwt`, `security-jwt-jwks`.

## Amendment (2026-12-13): request-local principal + method-level `#[pre_authorize]`

**Context.** Porting a Spring Boot sample exposed an ergonomic gap: Spring
controllers and services take no `Authentication` parameter, because
`SecurityContextHolder` is ambient and `@PreAuthorize` is applied by AOP. The
explicit `Principal` parameter is Rust-idiomatic, but threading `&Principal`
through every service signature is noise a Spring developer does not expect.

**Decision.** Keep the explicit path as the default and add an opt-in
Spring-shaped one:

1. `require_authenticated` scopes the principal in a **separate** task-local
   (`with_principal`, `current_principal`, `require_principal`) around the rest
   of the request. The §2 decision is unchanged: the principal is still *not*
   added to `RequestContext`/`SecurityContext`, because those propagate
   outbound. This task-local does not.
2. `#[pre_authorize("…")]` is also a proc-macro attribute on any function or
   method with a body. It rewrites the body to resolve the principal (**401**
   when absent) and check the same compile-time `Requirement` DSL (**403** when
   the grant is missing). It is a body rewrite, not a pointcut: N2/N5 stay in
   force, and only annotated code is guarded.
3. The `Principal` extractor remains for handlers that need identity itself
   (`/api/me`, the `@AuthenticationPrincipal` analogue); it is no longer
   required merely to authorize or to forward identity to a service.

**Consequences.** Spring-style service signatures (`find_all(&self)`) work with
no principal parameter, and a method guard still applies to internal callers
because the check lives in the method body. The cost is ambient state: tests
must use `with_principal`, and `tokio::spawn` does not inherit it (it is not
part of the context `BootTask` propagates), so background work must capture the
principal explicitly. Behavior is fail-closed: no principal → 401, missing
grant → 403.
