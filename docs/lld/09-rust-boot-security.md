# LLD 09 — `rust-boot-security` (authentication, JWT/JWKS, session cookies, guards)

> **Status (2026-12-13, ADR-0020):** as-built. Extraction (`Bearer`,
> `RequireAuth`, `CurrentUser`) shipped in increment 9; authentication
> (`Principal`, `Authenticator`, `JwtAuthenticator`), the `require_authenticated`
> middleware, and `RequireAnyRole` shipped in the authentication increment.
> Pointcut-style method security remains out of scope (HLD-01 N5); SpEL remains
> out of scope for predicates (HLD-01 N6).
>
> **Status (2026-12-22, ADR-0022):** browser session authentication
> (`SessionStore`, `SessionAuthenticator`, cookie/CSRF helpers) shipped under
> the `session` feature; see §8. OIDC login flows remain out of scope.

## 1. Scope and layering

`rust-boot-security` has three layers with deliberately different failure codes:

| Layer | Mechanism | Failure | Where |
|---|---|---|---|
| **Extraction** | `Bearer`, `RequireAuth`, `CurrentUser` over `RequestContext::security()` | 401 | `bearer.rs`, `extractors.rs` |
| **Authentication** | `Authenticator` trait → `Principal` in request extensions (`JwtAuthenticator`, `SessionAuthenticator`) | 401 (`AuthError`) | `authn.rs`, `middleware.rs`, `jwt.rs`, `session.rs` |
| **Cookie CSRF** | `require_csrf` double-submit check for cookie-authenticated unsafe methods | 403 (`AppError::Forbidden`) | `csrf.rs`, `middleware.rs` |
| **Authorization** | `RequireAnyRole<R>` or `principal.has_any_role(&[…])` | 403 (`AppError::Forbidden`) | `extractors.rs`, handler code |

Rules this LLD treats as invariants:

1. `AuthError` can only become 401. 403 is produced only by a role guard.
2. A `Principal` contains no credential material and is `Clone`; it is safe in
   request extensions. Claims are verified facts (not the credential) but may
   carry PII, so their `Debug` output is redacted by default (see §4.2).
3. Role/authority strings are parsed once (`Role::parse`) before they are stored;
   predicates never compare raw token strings.
4. The principal is request-local. It is **not** written into
   `RequestContext`/`SecurityContext`, because that context is propagated
   outbound (ADR-0006).
5. Authentication is opt-in: the default `security` feature has no JWT
   dependency and no key material.

## 2. Types (canonical)

```rust
pub struct Role(String);              // validated, prefix-normalized, non-secret
pub enum RoleError { Empty, TooLong, InvalidChar(char) }

pub struct Principal {
    subject: String,
    roles: Vec<Role>,                 // configured roles claim
    authorities: Vec<Role>,           // configured scope claim
    claims: Option<Claims>,           // verified claims; None for session/opaque
}

// Verified claim map + the log policy captured at authentication time.
// Manual `Debug`: names visible, values redacted unless allow-listed.
pub struct Claims { /* … */ }
pub struct ClaimLogPolicy { /* loggable, sensitive */ }

#[async_trait]
pub trait Authenticator: Send + Sync + 'static {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<Principal, AuthError>;
}

#[non_exhaustive]
pub enum AuthError {
    Missing, UnsupportedScheme, Malformed, InvalidToken, Expired, NotYetValid,
    InvalidSignature, InvalidIssuer, InvalidAudience, UnsupportedAlgorithm,
    MissingClaim(String), InvalidClaims, MissingRoles, MissingKeyId, UnknownKeyId,
    JwksUnavailable,
}
```

### 2.1 `Role` normalization

`Role::parse`:

1. trims surrounding whitespace;
2. strips **one** leading `ROLE_` or `SCOPE_` (ASCII-case-insensitive);
3. trims again; rejects empty, > 128 chars, or any whitespace/control character.

Comparison is case-sensitive after normalization. This makes Spring's
`hasRole("ROLE_admin")` mistake unavailable: both `"ROLE_admin"` and
`"admin"` normalize to `admin`.

### 2.2 `Principal` predicates

| Method | Reads | Spring analogue |
|---|---|---|
| `has_role(r)` / `has_any_role(&[…])` | `roles` | `hasRole` / `hasAnyRole` |
| `has_authority(a)` / `has_any_authority(&[…])` | `authorities` | `hasAuthority` |
| `subject()` | `sub` | `authentication.principal.id` |
| `claims()` | `claims` (`Option<&Claims>`) | the verified attribute map (`getTokenAttributes()` analogue) |

Query-side strings are normalized with the same parser, so
`has_any_role(&["ROLE_acme-user"])` matches a stored `acme-user`.

### 2.3 Session and CSRF types (feature `session`, ADR-0022)

```rust
pub struct Session {
    id: String,                 // opaque lookup key; masked in Debug
    principal: Principal,       // claims: None on the session path
    created_at: SystemTime,
    last_seen_at: SystemTime,
    expires_at: SystemTime,
}

#[async_trait]
pub trait SessionStore: Send + Sync + 'static {
    async fn load(&self, id: &str) -> Result<Option<Session>, SessionError>;
    async fn save(&self, session: Session) -> Result<(), SessionError>;
    async fn delete(&self, id: &str) -> Result<(), SessionError>;
    async fn touch(&self, id: &str, now: SystemTime)
        -> Result<Option<Session>, SessionError>; // deletes when expired
}

pub struct InMemorySessionStore { /* RwLock<HashMap<String, Session>> */ }

pub struct SessionCookieConfig {
    pub name: String, pub path: String, pub domain: Option<String>,
    pub secure: bool, pub same_site: SameSite,
}

pub struct SessionManager { /* store + cookie config + ttl */ }
pub struct SessionAuthenticator { /* store + cookie config */ }

pub struct CsrfConfig {
    pub enabled: bool, pub cookie_name: String, pub header_name: String,
    pub cookie_path: String, pub secure: bool, pub same_site: SameSite,
    pub bypass_headers: Vec<String>,
}
pub struct CsrfGuard { /* csrf config + the session cookie name */ }
pub enum CsrfInitError { Config(ConfigError), Invalid(SessionError) }

pub enum SameSite { Strict, Lax, None }
```

- Ids are 64 hex characters (244 random bits, two UUIDv4 values); the CSRF token
  uses the same generator. Neither is derived from the principal.
- `Session`'s `Debug` masks the id (it is a bearer-equivalent secret) and prints
  only subject/roles through the `Principal` implementation.
- The in-memory store uses `RwLock` interior mutability inside an immutable
  singleton (ADR-0008); no lock is held across an `.await`.
- `SessionStore` errors map to `AuthError::SessionStoreUnavailable` (401, fail
  closed); no backend detail reaches the client.


## 3. Middleware and extractors

```rust
// group-level: authenticate once, publish the principal
Router::new()
    .route("/acme/orders", get(list_orders))
    .route_layer(middleware::from_fn_with_state(
        authenticator, // Arc<dyn Authenticator>
        rust_boot_security::middleware::require_authenticated,
    ));
```

`require_authenticated`:

```
Authorization header
  → Authenticator::authenticate          Err(AuthError) → 401 (never reaches handler)
  → Principal
  → request.extensions_mut().insert(principal.clone())
  → with_principal(principal, next)      request-local scope, not propagated
  → next
```

Extractors (all `FromRequestParts`, so they run before a body extractor):

| Extractor | Present | Absent |
|---|---|---|
| `Principal` | clones the extension | 401 |
| `RequireAnyRole<R: RoleSet>` | 200 if any `R::ROLES` matches; else **403** | 401 |

`route_layer`, not `layer`: unmatched routes must remain 404 (Spring's method
security also does not turn an unmapped URL into a 401).

### 3.1 `#[pre_authorize("…")]` handler annotation

`#[controller]` consumes a `#[pre_authorize("…")]` method attribute at
expansion time and attaches `pre_authorize::authorize` as a per-route
`route_layer` (`MethodRouter::route_layer`). The predicate is a closed subset
parsed at compile time — never evaluated at runtime:

| Annotation | `Requirement` |
|---|---|
| `isAuthenticated()` | `Authenticated` (a `Principal` must be in extensions) |
| `hasRole('x')` / `hasAnyRole('x','y')` | `AnyRole` (reads `roles`) |
| `hasAuthority('x')` / `hasAnyAuthority('x','y')` | `AnyAuthority` (reads `authorities`) |

Result: **401** without a principal, **403** when the grant is absent, handler
otherwise. `isAuthenticated()` is the `Principal`-presence check, **not**
`RequireAuth`'s header-presence check. The guard does not authenticate: the app
still mounts `require_authenticated` on the router/route group. An unknown
predicate or malformed role list is a compile error. On a route handler the
attribute becomes a route layer; on a non-route method of the same impl it is
left in place and expands as the §3.2 body guard.

### 3.2 Request-local principal and method-level `#[pre_authorize]`

The explicit path stays the default: a handler takes the `Principal` extractor
only when it renders identity (the `/api/me` analogue of
`@AuthenticationPrincipal`), and a service takes `&Principal` only when it
actually consults identity.

For Spring-shaped code, `require_authenticated` also scopes the principal in a
**separate** task-local (`rust_boot_security::with_principal`) — deliberately
not a field of `RequestContext`/`SecurityContext`, which are propagated
outbound (ADR-0006, ADR-0020 §2):

```rust
// read it anywhere inside the request
let principal = rust_boot_security::current_principal();   // Option<Principal>
let principal = rust_boot_security::require_principal()?;  // 401 when absent
```

The `#[pre_authorize("…")]` proc-macro attribute then guards any function or
method with a body, using the same predicate DSL as §3.1:

```rust
#[component]
impl ItemService {
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn find_all(&self) -> Result<Vec<Item>, AppError> { … }
}
```

The body is rewritten to `require_principal()?` + `Requirement::check(..)?`
before the original body; the method must return `Result<_, E>` with
`E: From<AppError>`. It is a **body rewrite, not a pointcut** (HLD-01 N2/N5):
every call to the annotated method is guarded, but calls it makes to other
methods are not intercepted. The task-local is not inherited by `tokio::spawn`
(it is not part of the request context `BootTask` propagates), so background
work that needs identity must receive the principal as a value. Tests and
custom middleware use `with_principal(principal, async { … })`.

## 4. `JwtAuthenticator` (feature `jwt`)

### 4.1 Verification pipeline

```
raw header → Bearer::from_header_value (scheme check)
  → header_algorithm (base64url JOSE header, no trust)
      alg == none                  → UnsupportedAlgorithm
  → decode_header (kid, alg)
      alg ∉ allow-list             → UnsupportedAlgorithm
  → resolve key (static | JWKS by kid)
  → jsonwebtoken::decode::<Claims>
      exp/nbf (leeway), iss, aud, required claims → AuthError
  → sub required
  → roles claim + scope claim
      neither configured claim present → MissingRoles
  → Principal (subject, roles, authorities + verified claims)
```

`Claims` keeps `sub` typed and mirrors it back into the flattened map, so
`principal.subject()` and `claims["sub"]` agree; the library validates the raw
claims independently, so `exp`/`iss`/`aud` cannot be hidden by the typed shape.

### 4.2 Configuration (`security.jwt.*`)

Plain serde, `rename_all = "kebab-case"`, `deny_unknown_fields`. The section is
read with `Config::extract_prefix`, and its **presence is required** — a
`#[serde(default)]` struct must not silently become a key-less authenticator.

| Key | Default | Notes |
|---|---|---|
| `issuer` | none | strongly recommended |
| `audience` | none | strongly recommended |
| `roles-claim` | `roles` | array or single string; empty disables |
| `scope-claim` | none | array or space-delimited string |
| `algorithms` | `[RS256]` | token `alg` must be in this list |
| `leeway-secs` | `60` | clock skew for `exp`/`nbf` |
| `required-claims` | `[exp, sub]` | subset of `exp,nbf,aud,iss,sub`; unknown → startup error |
| `loggable-claims` | none | allow-list: only these claim *values* may be logged |
| `sensitive-claims` | none | deny-list: these claim values are always masked in logs |
| `jwks-url` | none | key source 1 (`jwt-jwks`, or injected `JwksSource`) |
| `jwks-cache-ttl-secs` | `3600` | freshness horizon |
| `jwks-min-refresh-secs` | `60` | fetch floor; `0` is rejected |
| `public-key` | none | key source 2: PEM (RSA/EC/Ed25519); **public**, safe in YAML |
| `secret` | none | key source 3: HMAC (`SecretString`), dev/test only |

Startup validation (`JwtInitError`):

- exactly one key source; zero → `NoKeySource`, several → `AmbiguousKeySource`;
- `algorithms` non-empty and parseable;
- a static key serves exactly one algorithm family; HMAC ↔ `public-key` and
  asymmetric ↔ `secret` are rejected; `jwks-url` + HS* is rejected;
- PEM parses under the selected family; `jwks-min-refresh-secs > 0`.

### 4.3 Key resolution and the JWKS cache

Static key: parsed once; `kid` is ignored.

JWKS (`JwksCache`):

```
state: { keys: Option<JwkSet>, fetched_at: Option<Instant>, last_attempt: Option<Instant> }
```

- fetch lazily on first use;
- refresh when `fetched_at` is older than TTL, when the `kid` is absent, or when
  the cache is empty — always subject to `last_attempt + min_refresh`;
- stamp `last_attempt` **before** the outbound fetch (single-flight: concurrent
  misses collapse into one request);
- on refresh failure, a still-valid cached key wins; with no usable key →
  `JwksUnavailable`;
- `kid` absent: accepted only when the set has exactly one key, otherwise
  `MissingKeyId` (trying every key would be a signature-probing oracle);
- `kid` present but unknown after a refresh → `UnknownKeyId`;
- `DecodingKey::from_jwk` failures → `UnsupportedAlgorithm`.

`JwksSource` is the seam: `HttpJwksSource` (5 s timeout, rustls) ships under
`jwt-jwks`; tests inject a static set; apps can inject an mTLS client or a
shared cache via `JwtAuthenticator::with_jwks_source`.

## 5. Error mapping

| `AuthError` | Status | Notes |
|---|---|---|
| `Missing`, `UnsupportedScheme`, `Malformed` | 401 | credential shape |
| `Expired`, `NotYetValid` | 401 | `exp`/`nbf` + leeway |
| `InvalidSignature`, `InvalidToken`, `InvalidClaims` | 401 | never echoes the token |
| `InvalidIssuer`, `InvalidAudience` | 401 | configuration mismatch |
| `UnsupportedAlgorithm` | 401 | includes `alg: none` |
| `MissingClaim(name)`, `MissingRoles` | 401 | claim *name* only, never a value |
| `MissingKeyId`, `UnknownKeyId`, `JwksUnavailable` | 401 | key resolution |
| role guard miss | **403** | `AppError::Forbidden`, not an `AuthError` |

`AuthError → AppError::Unauthorized` is a `From` impl; the problem body is the
generic 401 `ProblemDetail` with no detail field, so a client cannot use error
differences to probe a token.

## 6. Tests

| File | Covers |
|---|---|
| `src/principal.rs` | prefix normalization, invalid grants, role/authority separation, `has_any_role` query normalization, claims `Debug` redaction (default + allow/deny lists), claims equality ignoring the log policy |
| `src/extractors.rs` | `Principal` 401, `RequireAnyRole` 401/403/200, existing presence extractors |
| `tests/jwt.rs` | HS256 happy path, `Authorization` parsing, expiry, `alg:none`, missing-vs-empty grants, missing `sub`, wrong `iss`/`aud`, configurable claim name, static RSA PEM bound from YAML, key-source validation, `kid` selection (multi-key / single-key / unknown), 401 problem mapping, `Arc<dyn Authenticator>`, claims exposure + `sub` mirroring, claim-log redaction config |
| `tests/jwks_http.rs` | in-process JWKS endpoint, YAML `jwks-url` binding, `kid` selection, one fetch across requests, unknown-`kid` 401 without refetch |
| `tests/session.rs` | in-memory store save/load/touch/delete, expiry removal, cookie parsing across multiple `Cookie` headers, cookie attributes (`HttpOnly`, `SameSite`, `Secure`, `Max-Age`), authenticator 401 on missing/unknown/expired, CSRF safe-method bypass, stateless-header bypass, missing/mismatched token → 403, matching token → pass |

## 7. Non-goals / follow-ups

- **Pointcuts** (`@PreAuthorize` matching arbitrary methods, SpEL conditions):
  out of scope (HLD-01 N5, N6). Two explicit forms ship instead: the
  handler-level `#[pre_authorize("…")]` on `#[controller]` routes (§3.1), and
  the method-level attribute on functions you own (§3.2), which rewrites the
  body rather than intercepting calls. Neither is a proxy/pointcut, and neither
  interprets a runtime expression.
- **Runtime policy language** (CEL/Rhai) for ops-authored rules: separate,
  optional ADR; must keep `rust-boot-security` free of the interpreter.
- **Revocation / introspection (bearer JWT)**: `exp` is the revocation window for
  JWTs. Browser sessions *are* revocable (delete the store row, ADR-0022); a
  token-introspection `Authenticator` remains the extension point.
- **OIDC/OAuth2 flows** (authorization code, refresh, discovery): out of scope;
  the `Authenticator` trait can delegate to a dedicated crate.
- **Role hierarchies** (`ROLE_admin` ⊃ `ROLE_user`): not modeled; expand at
  authentication time if needed, never at check time.
- **Persistent session stores**: only `InMemorySessionStore` ships; a
  SQLx/SeaORM store (and Redis for v2) implements the same trait.
- **CSRF token binding**: the shipped double-submit compares two independent
  random values; HMAC-binding the token to the session id is a later hardening
  option (subdomain isolation is the residual risk).

## 8. Browser session authentication and CSRF (ADR-0022, feature `session`)

### 8.1 Configuration

`security.session.*` (`SessionConfig`, plain serde, `deny_unknown_fields`):

| Key | Default | Notes |
|---|---|---|
| `cookie-name` | `RUST_BOOT_SESSION` | |
| `cookie-path` | `/` | |
| `cookie-domain` | none | host-only when unset |
| `secure` | `true` | `false` only for plain-HTTP local development |
| `same-site` | `lax` | `strict`, `lax`, `none`; `none` requires `secure` |
| `ttl-secs` | `1800` | stored `expires_at` is authoritative |

`security.csrf.*` (`CsrfConfig`):

| Key | Default | Notes |
|---|---|---|
| `enabled` | `true` | |
| `cookie-name` | `RUST_BOOT_CSRF` | deliberately **not** `HttpOnly` |
| `header-name` | `x-csrf-token` | |
| `cookie-path` | `/` | |
| `secure` | `true` | |
| `same-site` | `lax` | |
| `bypass-headers` | `[authorization, x-api-key]` | stateless clients |

### 8.2 Authentication path

```
Cookie header → SessionCookieConfig::extract_id
  → SessionStore::touch(id, now)
       store error            → AuthError::SessionStoreUnavailable → 401
       None (unknown/expired) → AuthError::InvalidToken            → 401
       Some(session)          → session.principal (claims: None)
```

`SessionManager` owns the write half (`create`, `rotate`, `destroy`,
`cookie_header`, `clear_cookie`); handlers call it on login/logout.
`SessionAuthenticator` is per request and read-only. Login must call
`rotate(old_id, principal)`: an id presented before login is deleted, so a
pre-set cookie cannot survive privilege escalation (fixation).

### 8.3 CSRF path

`middleware::require_csrf` runs for every routed request; it reads the CSRF
cookie and the configured header and compares them with
`subtle::ConstantTimeEq` (length mismatch is an immediate reject). The decision
table is ADR-0022 §4: safe method → pass; bypass header → pass; no cookies →
pass; session cookie but no/mismatched token → **403**; equal token → pass.

### 8.4 Cookie attributes and isolation

`Set-Cookie` always includes `HttpOnly` (session only), `Path`, `SameSite`,
`Max-Age` on login, and `Secure` unless explicitly disabled. The session cookie
holds only the opaque id; the CSRF cookie holds only the random token. Neither
is written to `RequestContext`, and `BootHttpClient` still cannot forward
cookies (ADR-0006/0012, LLD-07 §2).

