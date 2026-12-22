# 0022. Browser session authentication (`SessionStore`, cookies) and CSRF protection

- **Status:** accepted
- **Date:** 2026-12-22
- **Builds on:** ADR-0020 (`Principal`/`Authenticator` is the common authentication shape; this ADR adds a second implementation, not a second model).
- **Uses:** ADR-0006/ADR-0012 (inbound credentials are never propagated outbound), ADR-0008 (interior-mutable state lives inside immutable singletons), ADR-0013 (secret discipline), ADR-0019 (`register_dyn` is the trait-object seam).
- **Clarifies:** HLD-01 **N7** (session *state* is not a DI bean scope).

## Context

`rust-boot-security` authenticates stateless credentials: `JwtAuthenticator` verifies a
bearer token and produces a `Principal` (ADR-0020). That is the right default for APIs,
but browser applications and BFFs (backend-for-frontend) need a credential the browser
can carry automatically: an `HttpOnly` session cookie backed by server-side state.

A cookie introduces a threat a bearer token does not: the browser attaches it to
cross-site requests, so every state-changing request authenticated by a cookie is a
CSRF candidate unless the app proves otherwise. Rolling this per application repeats
four recurring mistakes: a cookie holding identity or PII, no session-fixation
rotation, no `HttpOnly`/`SameSite`/`Secure` attributes, and CSRF checks that either
run on `GET` or are skipped for `POST`.

`Principal` was deliberately made protocol-agnostic (`claims: Option<Claims>`, `None`
for session/opaque tokens), so a session authenticator can produce the *same* principal
that role guards, `#[pre_authorize]`, and `RequireAnyRole` already consume. This ADR
uses that seam instead of inventing a parallel identity type.

## Decision

### 1. `SessionStore` is the persistence seam

```rust
#[async_trait]
pub trait SessionStore: Send + Sync + 'static {
    async fn load(&self, id: &str) -> Result<Option<Session>, SessionError>;
    async fn save(&self, session: Session) -> Result<(), SessionError>;
    async fn delete(&self, id: &str) -> Result<(), SessionError>;
    /// Refresh `last_seen_at`; deletes and returns `None` when the session has expired.
    async fn touch(&self, id: &str, now: SystemTime) -> Result<Option<Session>, SessionError>;
}
```

- Stores are registered with `ContextBuilder::register_dyn` (ADR-0019), so an app or a
  test can replace the implementation (`TestApp::replace_dyn`) without changing handlers.
- `InMemorySessionStore` ships for development and tests. A SQLx/SeaORM-backed store is
  a follow-up behind the same trait; Redis is v2 (the trait already fits it).
- The in-memory store keeps a `RwLock<HashMap<_, _>>` inside an immutable singleton:
  interior mutability is the ADR-0008 pattern, not a mutable bean.
- `SessionStore` failures are fail-closed: `AuthError::SessionStoreUnavailable` → 401.

### 2. The cookie is an opaque, server-side session id

- An id is **244 random bits** (two UUIDv4 values, 64 hex characters). It carries no
  subject, role, or claim, so leaking its *contents* is impossible: there are none.
- The cookie is **not signed**. A signature protects self-contained cookie state; this
  cookie is only a lookup key into a server-side store, and an attacker who guesses an
  id has 244 bits against them. The stateful store also makes logout and revocation
  real, which a self-contained JWT-in-cookie cannot offer.
- Login **rotates**: an existing session id is deleted before a new one is issued
  (session-fixation defence). Logout deletes the row and clears the cookie.

`SessionCookieConfig` (defaults in parentheses):

| Attribute | Default | Rule |
|---|---|---|
| `name` | `RUST_BOOT_SESSION` | configurable |
| `path` | `/` | configurable |
| `domain` | none | host-only by default |
| `secure` | **true** | must be `false` explicitly for plain-HTTP local development |
| `same-site` | **Lax** | `Strict`, `Lax`, or `None`; `None` requires `secure` |
| `http-only` | always | not configurable |
| `ttl-secs` | 1800 | `Max-Age`; the store's `expires_at` is authoritative |

### 3. `SessionAuthenticator` is an `Authenticator`

It reads the cookie from the request headers, calls `SessionStore::touch`, and returns
the stored `Principal` (`claims: None`). Consequences:

- `require_authenticated`, `Principal`, `RequireAnyRole`, and `#[pre_authorize]` work
  unchanged for cookie and bearer clients.
- A missing cookie is `AuthError::Missing`; an unknown/expired id is `AuthError::Expired`
  or `InvalidToken`; all are 401 with no detail.
- `SessionManager` (create/rotate/destroy/cookie headers) is the login/logout half,
  separate from the per-request authenticator.

### 4. CSRF is a double-submit check, enforced only for cookie auth

`CsrfGuard` issues a random token in a **non-`HttpOnly`** cookie (JavaScript must read it
to echo it back) and compares it, in constant time (`subtle::ConstantTimeEq`), with the
request header (default `X-CSRF-Token`).

`middleware::require_csrf` applies this table:

| Request | Result |
|---|---|
| safe method (`GET`, `HEAD`, `OPTIONS`, `TRACE`) | pass |
| carries `Authorization` or `X-API-Key` (stateless client) | pass |
| no session cookie and no CSRF cookie | pass (no cookie auth in play) |
| session cookie present, CSRF cookie/header missing or unequal | **403** `AppError::Forbidden` |
| CSRF cookie and header equal | pass |

The stateless bypass is safe because a cross-site attacker cannot set an arbitrary
request header without a CORS preflight. `bypass-headers` is configurable.

### 5. Failure codes stay split

- **401** — no/invalid/expired session, store unavailable (authentication).
- **403** — CSRF token missing or wrong, or an authenticated principal lacking a role
  (authorization).

### 6. Cookie isolation is unchanged

Inbound cookies terminate at the web/security boundary. `BootHttpClient` still never
compiles or forwards cookies (ADR-0006, ADR-0012, LLD-07 §2), and no session value is
written into `RequestContext`/`SecurityContext` (ADR-0020 §2).

### Reference configuration

```yaml
security:
  session:
    cookie-name: RUST_BOOT_SESSION
    cookie-path: /
    secure: true          # false only for plain-HTTP localhost development
    same-site: lax
    ttl-secs: 1800
  csrf:
    enabled: true
    cookie-name: RUST_BOOT_CSRF
    header-name: x-csrf-token
    secure: true
```

Wiring (login/logout own the cookies; the middleware owns the per-request check):

```rust
let store: Arc<dyn SessionStore> = Arc::new(InMemorySessionStore::new());
let session_config = SessionConfig::from_config(&config)?;
let manager = Arc::new(SessionManager::from_config(Arc::clone(&store), &session_config)?);
let authenticator = Arc::new(SessionAuthenticator::from_config(Arc::clone(&store), &session_config)?);
let csrf = CsrfGuard::from_config(&config, session_config.cookie_name.clone())?;

let protected = router
    .route_layer(middleware::from_fn_with_state(csrf, middleware::require_csrf))
    .route_layer(middleware::from_fn_with_state(
        authenticator as Arc<dyn Authenticator>,
        middleware::require_authenticated,
    ));
```

## Alternatives considered

- **JWT in an `HttpOnly` cookie (stateless).** Rejected: no server-side revocation,
  logout is only a cookie clear, and a stolen cookie is valid until `exp`. The
  stateless path already exists as a bearer token.
- **Sign but do not store (encrypted cookie).** Rejected for identity-bearing state:
  a key rotation invalidates every session, and PII/claims end up client-side. An
  opaque id plus a store keeps the cookie meaningless.
- **`SameSite=Strict` as the CSRF defence.** Rejected as the *only* defence: it breaks
  top-level navigation into the app and older clients; it remains a second layer.
- **CSRF enforced on every unsafe request, including bearer clients.** Rejected: a
  stateless API client has no CSRF cookie and no ambient authority to abuse; forcing a
  token would be ceremony. The bypass is header-based, which a browser cannot forge
  cross-site.
- **Session data as a DI bean scope.** Rejected: `N7` is about component lifetimes;
  HTTP session data flows through the store and extractors, never the registry.

## Consequences

**Easier:**
- Browser/BFF clients use the same `Principal`, guards, and 401/403 discipline as JWT.
- Logout, revocation, and idle expiry are real (a JWT cannot do this without a denylist).
- Tests can swap the store (`replace_dyn`) or use the in-memory one with no IdP.

**Harder / trade-offs:**
- Server-side state: horizontal deployments need a shared store (the DB-backed store
  or Redis), otherwise a session is pinned to one instance.
- Every cookie-authenticated unsafe request needs a CSRF token workflow on the client.
- The default `security` feature stays lean; `session` adds `uuid` + `subtle`.
- In-memory sessions vanish on restart (acceptable for dev/tests, documented).

**Normative security rules (do not regress):**
1. Session ids are generated by the framework, never accepted from the body.
2. Rotate on login; delete on logout; expire by both `Max-Age` and store time.
3. `HttpOnly` is always on for the session cookie; the CSRF cookie is the only
   script-readable one and contains no identity.
4. `Secure` defaults to true; `SameSite=None` without `Secure` is a startup error.
5. CSRF runs on unsafe methods whenever cookie authentication is active; never on
   `GET`; always constant-time compare.
6. Session values are never logged (cookie values are redacted) and never propagated
   outbound (ADR-0006/0012).
7. 401 means unauthenticated, 403 means authenticated-but-forbidden or failed CSRF.

## Related

- ADR-0020: `Principal`/`Authenticator`; this ADR adds a credential-type implementation.
- ADR-0006/0012: credential and cookie propagation defaults.
- ADR-0008: interior-mutable singletons (the store).
- ADR-0019: `register_dyn`/`replace_dyn` seam.
- HLD-03 §2 (layer stack), LLD-09 §8 (types and tests), LLD-03 §3 (CSRF layer).
- OIDC login flow (authorization code + PKCE) is a separate ADR: it *feeds* this session
  (or a JWT) after the IdP round-trip.

## Implementation note (2026-12-22)

Shipped in `rust-boot-security` behind the `session` feature:

- `src/session.rs` — `Session`, `SessionStore`, `InMemorySessionStore`,
  `SessionError`, `SessionCookieConfig`, `SameSite`, `SessionConfig`,
  `SessionManager`, `SessionAuthenticator`.
- `src/csrf.rs` — `CsrfConfig`, `CsrfGuard` (double-submit cookie, constant-time
  comparison).
- `src/middleware.rs` — `require_csrf`.
- `src/authn.rs` — `AuthError::SessionStoreUnavailable` (fail-closed 401).
- Umbrella feature: `security-session`.
- Sample: `examples/session-demo` (login → cookie → protected route → CSRF-guarded
  logout), exercised by an in-process integration test.
