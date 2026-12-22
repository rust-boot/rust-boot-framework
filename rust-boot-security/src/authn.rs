//! The authentication seam: [`Authenticator`], [`Principal`], and the typed
//! [`AuthError`] (ADR-0020).
//!
//! This is the boundary HLD-01 N5 used to stop short of: extraction produced a
//! credential (`Bearer`) but nothing turned it into authenticated facts. An
//! [`Authenticator`] does exactly that — verify the credential, then map its
//! claims into a [`Principal`]. Authorization (`has_any_role`, row guards) is a
//! *consumer* of the principal and belongs to the handler layer, not here.

use rust_boot_web::AppError;
use thiserror::Error;

use crate::principal::Principal;

/// Why authentication did not produce a [`Principal`].
///
/// Every variant maps to **401 Unauthorized**: authentication failed, so the
/// client is told *what* to fix (obtain a valid credential) without learning
/// which check failed. Authorization failures (a valid principal lacking a
/// role) are **403 Forbidden** and are produced by the handler/guard layer,
/// not by this type (ADR-0020 §3).
///
/// Deliberately carries no token material (ADR-0013): only public claim *names*
/// (e.g. `"sub"`) ever appear in a variant.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum AuthError {
    /// No `Authorization` value on the request.
    #[error("missing authorization credential")]
    Missing,
    /// The scheme is present but not `bearer` (e.g. `Basic`, `Digest`).
    #[error("unsupported authorization scheme (bearer required)")]
    UnsupportedScheme,
    /// A bearer header with no token after the scheme (or otherwise unparseable).
    #[error("malformed credential")]
    Malformed,
    /// The token is structurally invalid or its signature/key format is bad.
    #[error("invalid token")]
    InvalidToken,
    /// The token's `exp` has passed (beyond the configured leeway).
    #[error("token expired")]
    Expired,
    /// The token's `nbf` is in the future (beyond the configured leeway).
    #[error("token not yet valid")]
    NotYetValid,
    /// Signature verification failed.
    #[error("invalid token signature")]
    InvalidSignature,
    /// `iss` did not match the configured issuer.
    #[error("invalid token issuer")]
    InvalidIssuer,
    /// `aud` did not match the configured audience.
    #[error("invalid token audience")]
    InvalidAudience,
    /// The token's `alg` is not in the configured allow-list (includes `none`).
    #[error("token algorithm not allowed")]
    UnsupportedAlgorithm,
    /// A required claim (per configuration) was absent — e.g. `sub` or `exp`.
    #[error("missing required claim `{0}`")]
    MissingClaim(String),
    /// A configured roles/scope claim was present but not a string/list of strings.
    #[error("malformed claims")]
    InvalidClaims,
    /// The token carries neither the roles claim nor the scope claim.
    #[error("token carries no roles claim")]
    MissingRoles,
    /// JWKS lookup could not choose a key: the token has no `kid` and the set
    /// has more than one key.
    #[error("missing key id (`kid`) in token header")]
    MissingKeyId,
    /// The token's `kid` is not present in the JWKS (after a refresh attempt).
    #[error("unknown key id (`kid`) in token header")]
    UnknownKeyId,
    /// The JWKS endpoint could not be reached or returned an unusable document.
    #[error("JWKS unavailable")]
    JwksUnavailable,
    /// The browser-session store could not be reached (ADR-0022). Fail closed:
    /// an unreachable store means the credential cannot be verified.
    #[error("session store unavailable")]
    SessionStoreUnavailable,
}

impl AuthError {
    /// Stable machine-readable code for logs, metrics, and
    /// [`audit`](crate::audit) events.
    ///
    /// Part of the observability contract (rename = breaking change); never
    /// contains token material.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::UnsupportedScheme => "unsupported-scheme",
            Self::Malformed => "malformed",
            Self::InvalidToken => "invalid-token",
            Self::Expired => "expired",
            Self::NotYetValid => "not-yet-valid",
            Self::InvalidSignature => "invalid-signature",
            Self::InvalidIssuer => "invalid-issuer",
            Self::InvalidAudience => "invalid-audience",
            Self::UnsupportedAlgorithm => "unsupported-algorithm",
            Self::MissingClaim(_) => "missing-claim",
            Self::InvalidClaims => "invalid-claims",
            Self::MissingRoles => "missing-roles",
            Self::MissingKeyId => "missing-key-id",
            Self::UnknownKeyId => "unknown-key-id",
            Self::JwksUnavailable => "jwks-unavailable",
            Self::SessionStoreUnavailable => "session-store-unavailable",
        }
    }
}

impl From<AuthError> for AppError {
    /// Authentication failures are 401; the RFC 7807 body carries no detail
    /// beyond the generic "unauthorized" title (ADR-0013, ADR-0020 §3).
    fn from(_: AuthError) -> Self {
        AppError::Unauthorized
    }
}

/// Turns a request's credential into a [`Principal`] (ADR-0020).
///
/// Implementations own the trust decision: verify the signature/issuer/expiry
/// and map claims to roles. The framework ships `JwtAuthenticator` behind the
/// `jwt` feature; an app that uses opaque tokens, sessions, or a third-party
/// IdP implements this trait instead.
///
/// # Contract
/// - `Err(AuthError)` → the middleware maps it to **401**.
/// - `Ok(Principal)` — even with an empty `roles` — means *authentication*
///   succeeded; authorization is a separate check (**403**).
#[async_trait::async_trait]
pub trait Authenticator: Send + Sync + 'static {
    /// Authenticate the request's headers, producing a principal or a typed
    /// failure. Implementations must be idempotent and side-effect free.
    async fn authenticate(&self, headers: &http::HeaderMap) -> Result<Principal, AuthError>;
}
