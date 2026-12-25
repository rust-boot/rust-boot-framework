#![forbid(unsafe_code)]

//! `rust-boot-security` — authentication primitives and bearer extraction.
//!
//! Two layers, deliberately separated (ADR-0020):
//!
//! ## Authentication (`Authenticator` → `Principal`)
//!
//! HLD-01 N5 used to stop at *extraction*: a credential was parsed but never
//! turned into authenticated facts. [`Authenticator`] is that seam. An
//! implementation verifies a credential and maps its claims into a
//! [`Principal`] (subject, roles, authorities); the framework ships
//! `JwtAuthenticator` behind the `jwt` feature (`jwks-url` additionally
//! needs `jwt-jwks`). [`middleware::require_authenticated`] runs it once per
//! request and stores the principal in request extensions; [`Principal`] and
//! [`RequireAnyRole`] recover it in a handler. Authentication failure is
//! **401**; an authenticated principal lacking a role is **403** — the
//! `@PreAuthorize("hasAnyRole(...)")` equivalent, expressed in types.
//!
//! ## Request-local principal (opt-in)
//!
//! [`middleware::require_authenticated`] also scopes the principal in a
//! **separate** task-local ([`with_principal`], [`current_principal`],
//! [`require_principal`]) around the rest of the request. It is deliberately
//! not part of `RequestContext`/`SecurityContext`, which propagate outbound
//! (ADR-0006, ADR-0020 amendment): a method-level `#[pre_authorize("…")]`
//! guard or a service can read identity without a parameter, while the
//! explicit [`Principal`] extractor stays the default for handlers that need
//! identity itself.
//!
//! ## Extraction (`Bearer`, `RequireAuth`, `CurrentUser`)
//!
//! The consumer side of the credential the core propagator already extracts
//! into `RequestContext::security()` on inbound requests (`rust-boot-core`
//! `DefaultPropagator::extract`):
//!
//! - [`Bearer`] — a parsed `Authorization: Bearer <token>` credential.
//!   Holds the token as a [`rust_boot_core::SecretString`]: redacted `Debug`, zeroized on
//!   drop, value only via `ExposeSecret` (ADR-0013). Deliberately `!Clone`
//!   and `!PartialEq`.
//! - [`RequireAuth`] — a *presence* guard extractor: 401 unless the request
//!   carries an authorization header (scheme-agnostic; validity is not
//!   checked here).
//! - [`CurrentUser`] — the bearer extractor: parses and yields [`Bearer`].
//!   The name follows the Spring `@CurrentUser` idiom, but note well: it is
//!   a **credential**, not a principal. Use [`Principal`] when you need
//!   authenticated facts.
//!
//! ## Browser sessions (feature `session`, ADR-0022)
//!
//! [`SessionAuthenticator`] resolves an opaque `HttpOnly` session cookie
//! through a [`SessionStore`] into the same [`Principal`], so role guards work
//! identically for cookie and bearer clients. [`SessionManager`] is the
//! login/logout half (issue, rotate, destroy), and
//! [`middleware::require_csrf`] enforces the double-submit CSRF check on
//! unsafe methods whenever cookie authentication is in play. Cookies are
//! terminated at this boundary and never propagated outbound (ADR-0006/0012).
//!
//! Errors map onto the web layer's RFC 7807 [`rust_boot_web::AppError`] (401 `Unauthorized`)
//! so handlers return `Result<_, AppError>` uniformly. Method-security
//! *pointcuts* remain out of scope (HLD-01 N5); per-handler role guards ship as
//! [`RequireAnyRole`], and the `#[pre_authorize("…")]` annotation on a
//! `#[controller]` route is the same guard expressed on the router
//! ([`pre_authorize`]).
//!
//! The scheme-prefix stripping happens *here* (not in core):
//! `SecurityContext.authorization` stores the raw header value; [`Bearer`]
//! splits off the `bearer` scheme. As a consequence, an outbound
//! `TokenExchanger` receives the full header value as `incoming` (so raw
//! forwarding re-emits it byte-identical).

pub mod audit;
mod authn;
mod bearer;
mod context;
#[cfg(feature = "session")]
pub mod csrf;
mod extractors;
pub mod middleware;
pub mod pre_authorize;
mod principal;
#[cfg(feature = "session")]
pub mod session;

#[cfg(feature = "jwt")]
pub mod jwt;

pub use audit::{AuditEvent, AuditOutcome, AUDIT_TARGET};
pub use authn::{AuthError, Authenticator};
pub use bearer::Bearer;
pub use context::{current_principal, require_principal, with_principal};
#[cfg(feature = "session")]
pub use csrf::{CsrfConfig, CsrfGuard, CsrfInitError};
pub use extractors::{CurrentUser, RequireAnyRole, RequireAuth, RoleSet};
pub use pre_authorize::{authorize, Requirement};
pub use principal::{
    ClaimLogPolicy, Claims, Principal, Role, RoleError, MAX_GRANT_LEN, REDACTED_CLAIM_VALUE,
    ROLE_PREFIX, SCOPE_PREFIX,
};
#[cfg(feature = "session")]
pub use session::{
    InMemorySessionStore, SameSite, Session, SessionAuthenticator, SessionConfig,
    SessionCookieConfig, SessionError, SessionManager, SessionStore,
};

#[cfg(feature = "jwt-jwks")]
pub use jwt::HttpJwksSource;
#[cfg(feature = "jwt")]
pub use jwt::{JwksSource, JwtAuthenticator, JwtConfig, JwtInitError};

/// Mask a raw `Authorization` header value for diagnostics/logging:
/// keeps the scheme word, replaces the credential with a fixed marker.
/// This is the *only* sanctioned way to put an authorization-ish string in
/// a log line — and it never calls `ExposeSecret` (ADR-0013).
///
/// `"Bearer abc123"` → `"Bearer ****"`. A value with no separable scheme
/// (or empty) fully masks.
#[must_use]
pub fn mask_authorization_header(raw: &str) -> String {
    match raw.split_once(char::is_whitespace) {
        Some((scheme, _value)) if !scheme.is_empty() => format!("{scheme} ****"),
        _ => "****".to_string(),
    }
}
