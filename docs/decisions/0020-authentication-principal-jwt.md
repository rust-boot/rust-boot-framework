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
    subject: String,            // stable identity (`sub` on the JWT path)
    roles: Vec<Role>,           // from the configured roles claim
    authorities: Vec<Role>,     // from the configured scope claim
    claims: Option<Claims>,     // verified claims (2026-12-21 amendment); None for session/opaque
}
```

- `Role` is a validated newtype: non-empty, ≤ 128 chars, no whitespace/control
  characters. `Role::parse` strips a leading `ROLE_`/`SCOPE_`
  (case-insensitively) **once**, at the boundary, so predicates compare bare
  names (`acme-user`, `orders:read`). Comparison is case-sensitive.
- `roles` and `authorities` are separate fields, mirroring Spring's
  `hasRole`/`hasAuthority` distinction instead of relying on prefixes at the
  call site.
- `claims` is `Option<Claims>`: `Some` when the authenticator verified
  claim-bearing credentials (JWT), `None` for session/opaque tokens, so
  `Principal` stays one shape for every credential type.
- `Principal` is `Clone` and holds no credential material (the token never
  enters it). Claims are verified *facts*, not the credential — but they can
  carry PII, so their logging is governed by the claim-redaction config
  (`loggable-claims`/`sensitive-claims`, 2026-12-21 amendment), not a derived
  `Debug`.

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

    # Claim logging (2026-12-21 amendment; optional):
    loggable-claims: [sub]                     # only these claim values may be logged
    sensitive-claims: [email, name]            # never logged, even if allow-listed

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
- `Principal` now holds `Option<Claims>` (2026-12-21), which makes `serde_json`
  a mandatory dependency (previously optional behind `jwt`) and shrinks the
  derived traits to `Clone, PartialEq` (`serde_json::Value` is not `Eq`/`Hash`);
  equality now compares claims.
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
8. Never log claim *values*: `Claims` `Debug` masks values by default, and a
   value reaches a log only if its claim is in `loggable-claims` and not in
   `sensitive-claims`; never log the claims map wholesale (PII; 2026-12-21
   amendment).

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

## Amendment (2026-12-21): `Principal` carries verified claims, `sub` is mirrored, and claim logging is configurable

**Context.** `JwtAuthenticator::authenticate_token` verifies the JWT via
`jsonwebtoken::decode::<Claims>` and then discards `claims.extra`, returning a
`Principal` that holds only `subject`, `roles`, and `authorities`. Custom
`Authenticator` wrappers (such as `examples/sample-rust-boot/src/auth.rs`
reading Keycloak's nested `realm_access.roles`, or apps reading `admin`,
`name`, `acr`, `amr`, or tenant claims) are forced to base64-decode the JWT
payload a second time after verification — duplicating parsing logic and
inviting copy-paste bugs where a caller forgets to verify first. Handlers hit
the same wall: `/api/me` re-decodes the token just to render display claims
(`exp`, `name`, `email`, `preferred_username`).

At the same time, real tokens vary in how authorities are carried: some IdPs
emit a space-delimited `scope` string, while others emit a JSON array under a
custom claim name such as `scopes: ["payment.read", ...]`. Production tokens
must still satisfy standard validation (`exp`, `sub`, and typically `iss`/`aud`
with asymmetric `RS256`/JWKS).

**Decision.** `Principal` gains an optional verified-claims field; there is no
parallel return type to thread:

```rust
pub struct Claims {
    // Verified top-level claims (the decoded `claims.extra`), plus `sub` mirrored
    // back in (see below). Exposes `get(name) -> Option<&Value>`; `Debug` masks
    // values per the logging configuration.
    map: serde_json::Map<String, serde_json::Value>,
    // redaction set, captured at construction and carried with the principal
}

pub struct Principal {
    subject: String,            // stable identity; populated from `claims["sub"]` on the JWT path
    roles: Vec<Role>,           // from the configured roles claim
    authorities: Vec<Role>,     // from the configured scope claim
    claims: Option<Claims>,     // None for session/opaque tokens
}
```

- **`claims` is `Option<Claims>`**, so `Principal` stays protocol-agnostic: a
  session-cookie or opaque-token `Authenticator` builds a principal with
  `claims: None` (or `Some` with its own attributes) and no JWT concept leaks
  into the trait. The §1 "one shape for every credential type" promise holds.
- **`subject` remains a dedicated field.** The JWT path reads `sub` from the
  verified claims and *also* mirrors it back into the map, so
  `principal.subject()` and `claims["sub"]` are the same value. `subject()`
  returns the field — a session principal has a subject but no claims map — and
  the field is populated from `claims["sub"]` at construction, giving one
  origin.
- **`Authenticator::authenticate` and `authenticate_token` signatures are
  unchanged** (`Result<Principal, AuthError>`): the claims now ride *inside*
  `Principal`, so the middleware → request extensions → handler path exposes
  them with no second extractor and no `decode_claims` re-decode.
- **Custom wrappers copy the verifier's claims.** `KeycloakAuthenticator` maps
  `realm_access.roles` into `roles`, then copies the verifier's `Claims` into
  the principal it rebuilds, so downstream reads one verified map.
- **Claim logging is redacted by default and configurable.** `Claims` implements
  `Debug` manually: claim *keys* are shown, *values* are masked unless
  allow-listed. `security.jwt.loggable-claims` is the allow-list of the only
  claims whose values may appear in logs; `security.jwt.sensitive-claims` is a
  deny-list that is always masked even when otherwise allow-listed. The
  redaction set is captured at construction and travels with the principal.

- Authority checks like `#[pre_authorize("hasAuthority('payment.read')")]` work
  directly with array-valued claims by setting `security.jwt.scope-claim`
  (e.g. `scope-claim: scopes`), because `collect_grants` already accepts both
  `Value::Array` of strings and `Value::String`.

**Logging and PII.** Claims routinely carry PII (`email`, `name`,
`preferred_username`, tenant ids). The framework guarantees its *own* logging
never writes a claim value unless the claim is in `loggable-claims` and not in
`sensitive-claims`; it cannot stop application code from logging
`principal.claims().get("email")` by hand. For a hard guarantee, a future
`exclude-claims` key would drop a claim from the map entirely so the handler
never sees it (data minimization).

**Required JWT attributes and configuration.**

| Claim / Setting | Requirement | Why |
|---|---|---|
| `exp` | **Required** (`required-claims: [exp, sub]`, default) | Prevents infinite-lifetime stolen tokens |
| `sub` | **Required** (`required-claims: [exp, sub]`, default) | Stable subject identity on `Principal` |
| `iss` / `aud` | **Recommended** (`issuer` + `audience` set) | Prevents cross-tenant / cross-service token confusion |
| `alg` / key | Asymmetric (`RS256`/`ES256`/`EdDSA`) + `jwks-url` or `public-key` | Avoids sharing symmetric secrets with resource servers |
| `scopes` / `scope` | `scope-claim: scopes` (or `scope`) | Populates `Principal::authorities()` for `hasAuthority(...)` |

### Validation examples

#### 1. JWT payload + `application.yml`

Payload (with `exp`, `sub`, `iss`, `aud`, and `scopes`):

```json
{
  "sub": "1234567890",
  "name": "John Doe",
  "admin": true,
  "iss": "https://idp.example.com",
  "aud": "payments-api",
  "iat": 1700000000,
  "exp": 1700003600,
  "scopes": [
    "payment.read",
    "payment.submit",
    "payment.approve",
    "account.read"
  ]
}
```

Configuration (`application.yml`):

```yaml
security:
  jwt:
    issuer: https://idp.example.com
    audience: payments-api
    algorithms: [RS256]
    jwks-url: https://idp.example.com/.well-known/jwks.json
    scope-claim: scopes
    roles-claim: ""            # optional if scopes is always present
    required-claims: [exp, sub]
    loggable-claims: [sub]                     # only these claim values may be logged
    sensitive-claims: [email, name]            # never logged, even if allow-listed
```

Controller route guard:

```rust
#[controller("/api/payments")]
impl PaymentController {
    #[get("")]
    #[pre_authorize("hasAuthority('payment.read')")]
    async fn list(principal: Principal) -> Result<Json<Vec<String>>, AppError> {
        Ok(Json(vec![principal.subject().to_owned()]))
    }
}
```

#### 2. End-to-end validation test (`#[tokio::test]`)

```rust
use std::sync::Arc;
use axum::{middleware, routing::get, Json, Router};
use jsonwebtoken::{encode, get_current_timestamp, Algorithm, EncodingKey, Header};
use rust_boot_core::SecretString;
use rust_boot_security::{
    middleware::require_authenticated, pre_authorize, AuthError, Authenticator,
    JwtAuthenticator, JwtConfig, Principal,
};
use serde_json::json;

#[tokio::test]
async fn validates_array_scopes_required_exp_and_verified_claims() {
    let secret = "test-secret-at-least-32-bytes-long!!";
    let cfg = JwtConfig {
        secret: Some(SecretString::from(secret.to_owned())),
        algorithms: vec!["HS256".to_owned()],
        issuer: Some("https://idp.example.com".to_owned()),
        audience: Some("payments-api".to_owned()),
        scope_claim: Some("scopes".to_owned()),
        roles_claim: String::new(),
        required_claims: vec!["exp".to_owned(), "sub".to_owned()],
        leeway_secs: 0,
        ..JwtConfig::default()
    };
    let auth = Arc::new(JwtAuthenticator::new(cfg).unwrap());
    let key = EncodingKey::from_secret(secret.as_bytes());

    // 1. Valid token with `exp`, `sub`, `iss`, `aud`, `scopes`, and custom claims (`admin`, `name`)
    let valid_token = encode(
        &Header::new(Algorithm::HS256),
        &json!({
            "sub": "1234567890",
            "name": "John Doe",
            "admin": true,
            "iss": "https://idp.example.com",
            "aud": "payments-api",
            "exp": get_current_timestamp() + 300,
            "scopes": ["payment.read", "payment.submit"]
        }),
        &key,
    ).unwrap();

    let principal = auth.authenticate_token(&valid_token).await.unwrap();
    let claims = principal.claims().expect("JWT principal carries claims");
    assert!(principal.has_authority("payment.read"));
    assert_eq!(claims.get("sub").and_then(|v| v.as_str()), Some("1234567890"));
    assert_eq!(claims.get("admin").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(claims.get("name").and_then(|v| v.as_str()), Some("John Doe"));

    // Check `#[pre_authorize("hasAuthority('payment.read')")]` requirement:
    assert!(pre_authorize::Requirement::AnyAuthority(&["payment.read"]).check(&principal).is_ok());
    assert!(pre_authorize::Requirement::AnyAuthority(&["payment.approve"]).check(&principal).is_err());

    // 2. Token missing `exp` is rejected (401 MissingClaim("exp"))
    let no_exp_token = encode(
        &Header::new(Algorithm::HS256),
        &json!({
            "sub": "1234567890",
            "iss": "https://idp.example.com",
            "aud": "payments-api",
            "scopes": ["payment.read"]
        }),
        &key,
    ).unwrap();
    assert!(matches!(
        auth.authenticate_token(&no_exp_token).await,
        Err(AuthError::MissingClaim(ref c)) if c == "exp"
    ));
}
```

### TODO (implementation follow-ups)

- [ ] **`rust-boot-security/src/principal.rs`**: add `Claims` (wrapping
  `serde_json::Map<String, Value>` + a redaction set), add
  `claims: Option<Claims>` to `Principal`, drop the `Eq`/`Hash` derives, and
  implement `Debug` manually with value redaction. Add `Claims::get` /
  iteration and a `Principal::claims()` accessor.
- [ ] **`rust-boot-security/src/jwt.rs`**: populate `claims: Some(...)` from
  `claims.extra`, mirror `sub` back into the map, and thread `loggable-claims`
  / `sensitive-claims` from `JwtConfig` into the redaction set.
  `authenticate_token` keeps returning `Result<Principal, AuthError>`.
- [ ] **`rust-boot-security/Cargo.toml`**: move `serde_json` (and `serde`) from
  optional to mandatory, and update the `jwt` feature accordingly.
- [ ] **`examples/sample-rust-boot/src/auth.rs`**: in `KeycloakAuthenticator`,
  drop `decode_claims`; read `realm_access.roles` from the verifier's
  `principal.claims()`, and copy the verifier's claims into the rebuilt
  principal (`Principal::new(...).with_claims(...)` or equivalent).
- [ ] **`examples/sample-rust-boot/src/controllers.rs`**: `MeController::me`
  reads `exp`/`name`/`email`/`preferred_username` from `principal.claims()`
  instead of `decode_claims`, so the direct `base64` dependency in the example
  can be removed.
- [ ] **Tests (`rust-boot-security` & `examples/sample-rust-boot`)**:
  - Update `Principal::new` call sites (add the claims argument) in
    `principal.rs`, `extractors.rs`, `context.rs`, `jwt.rs`,
    `pre_authorize.rs`, and `tests/*`; `rs256_jwks.rs` now reads claims via
    `principal.claims()`.
  - Add integration tests covering:
    1. Array-valued `scopes` with `scope-claim: scopes` and
       `#[pre_authorize("hasAuthority('payment.read')")]` (`200` when present,
       `403` when missing).
    2. Custom claim extraction (`admin`, `name`, `realm_access.roles`) and
       `sub` mirroring from `principal.claims()`.
    3. Claim-log redaction: `sensitive-claims`/`loggable-claims` mask `Debug`
       output; default redacts all values.
    4. Rejection (`401`) when `exp` is missing under default `required-claims`,
       expired, or tampered.
- [ ] **(Optional future enhancement)**:
  - `exclude-claims` to drop sensitive claims from the map entirely (data
    minimization — the handler never sees them).
  - JSON Pointer syntax (e.g. `roles-claim: "/realm_access/roles"`) in
    `JwtConfig` so nested IdP role claims work via configuration alone.
