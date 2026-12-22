//! CSRF protection for cookie-based authentication (ADR-0022, feature
//! `session`).
//!
//! The double-submit pattern: a random token lives in a script-readable cookie
//! (JavaScript echoes it in a request header), and the server compares the two
//! in constant time. No server-side state is needed for the token itself.
//!
//! Enforcement is scoped to requests that actually use ambient cookie
//! authority: safe methods pass, stateless clients (`Authorization`,
//! `X-API-Key`) pass, and a request with no session/CSRF cookie passes. A
//! session cookie without a matching token is **403** (`AppError::Forbidden`),
//! never 401.

use std::time::Duration;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use http::{HeaderMap, Method};
use rust_boot_core::Config;
use rust_boot_web::AppError;
use subtle::ConstantTimeEq;

use crate::session::{cookie_value, is_token, new_token, set_cookie, SameSite, SessionError};

/// The config prefix [`CsrfConfig::from_config`] reads: `security.csrf.*`.
pub const CONFIG_PREFIX: &str = "security.csrf";

/// Default CSRF cookie name.
pub const DEFAULT_COOKIE_NAME: &str = "RUST_BOOT_CSRF";

/// Default CSRF header name.
pub const DEFAULT_HEADER_NAME: &str = "x-csrf-token";

/// `security.csrf.*` configuration.
///
/// Plain serde, `deny_unknown_fields`; the section is required when
/// [`from_config`](Self::from_config) is used, [`Default`] covers programmatic
/// construction.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct CsrfConfig {
    /// Master switch (default on).
    pub enabled: bool,
    /// Token cookie name. Deliberately **not** `HttpOnly`: JavaScript must read
    /// it to echo the header.
    pub cookie_name: String,
    /// Request header compared against the cookie.
    pub header_name: String,
    /// Token cookie path.
    pub cookie_path: String,
    /// `Secure` attribute for the token cookie.
    pub secure: bool,
    /// `SameSite` attribute for the token cookie.
    pub same_site: SameSite,
    /// Headers that mark a stateless client, which has no ambient cookie
    /// authority to abuse (`authorization`, `x-api-key`).
    pub bypass_headers: Vec<String>,
}

impl Default for CsrfConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cookie_name: DEFAULT_COOKIE_NAME.to_owned(),
            header_name: DEFAULT_HEADER_NAME.to_owned(),
            cookie_path: "/".to_owned(),
            secure: true,
            same_site: SameSite::Lax,
            bypass_headers: vec!["authorization".to_owned(), "x-api-key".to_owned()],
        }
    }
}

impl CsrfConfig {
    /// Bind `security.csrf.*` from merged config.
    pub fn from_config(config: &Config) -> Result<Self, rust_boot_core::ConfigError> {
        config.extract_prefix(CONFIG_PREFIX)
    }

    /// Validate cookie/header names and the `SameSite`/`Secure` pairing.
    pub fn validate(&self) -> Result<(), SessionError> {
        if !is_token(&self.cookie_name) {
            return Err(SessionError::InvalidConfig("csrf.cookie-name"));
        }
        if self.header_name.is_empty()
            || self
                .header_name
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(SessionError::InvalidConfig("csrf.header-name"));
        }
        if !self.cookie_path.starts_with('/') {
            return Err(SessionError::InvalidConfig("csrf.cookie-path"));
        }
        if self.same_site == SameSite::None && !self.secure {
            return Err(SessionError::InvalidConfig(
                "csrf same-site=none requires secure=true",
            ));
        }
        Ok(())
    }
}

/// Why a [`CsrfGuard`] could not be built from configuration.
#[derive(Debug, thiserror::Error)]
pub enum CsrfInitError {
    /// The `security.csrf` section did not bind.
    #[error(transparent)]
    Config(#[from] rust_boot_core::ConfigError),
    /// A bound value is unusable (bad name, `SameSite=None` without `Secure`).
    #[error(transparent)]
    Invalid(#[from] SessionError),
}

/// Issues CSRF tokens and decides whether a request carries a valid one.
///
/// Construct it with the session cookie name so a session without a token is
/// rejected rather than waved through.
#[derive(Debug, Clone)]
pub struct CsrfGuard {
    config: CsrfConfig,
    session_cookie_name: String,
}

impl CsrfGuard {
    /// Build from an explicit config and the session cookie name in use.
    #[must_use]
    pub fn new(config: CsrfConfig, session_cookie_name: impl Into<String>) -> Self {
        Self {
            config,
            session_cookie_name: session_cookie_name.into(),
        }
    }

    /// Build from `security.csrf.*` and the session cookie name in use.
    pub fn from_config(
        config: &Config,
        session_cookie_name: impl Into<String>,
    ) -> Result<Self, CsrfInitError> {
        let csrf = CsrfConfig::from_config(config)?;
        csrf.validate()?;
        Ok(Self::new(csrf, session_cookie_name))
    }

    /// The configuration in use.
    #[must_use]
    pub fn config(&self) -> &CsrfConfig {
        &self.config
    }

    /// A fresh random token.
    #[must_use]
    pub fn token(&self) -> String {
        new_token()
    }

    /// `Set-Cookie` value carrying the token (script-readable by design).
    #[must_use]
    pub fn cookie_header(&self, token: &str, max_age: Duration) -> String {
        set_cookie(
            &self.config.cookie_name,
            token,
            &self.config.cookie_path,
            None,
            Some(max_age),
            self.config.secure,
            false,
            self.config.same_site,
        )
    }

    /// `Set-Cookie` value removing the token.
    #[must_use]
    pub fn clear_cookie(&self) -> String {
        set_cookie(
            &self.config.cookie_name,
            "",
            &self.config.cookie_path,
            None,
            Some(Duration::ZERO),
            self.config.secure,
            false,
            self.config.same_site,
        )
    }

    /// The token from the request cookie.
    #[must_use]
    pub fn cookie_token<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        cookie_value(headers, &self.config.cookie_name)
    }

    /// The token from the request header.
    #[must_use]
    pub fn header_token<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        headers
            .get(self.config.header_name.as_str())
            .and_then(|value| value.to_str().ok())
    }

    /// Whether the request presents a session cookie.
    #[must_use]
    pub fn session_present(&self, headers: &HeaderMap) -> bool {
        cookie_value(headers, &self.session_cookie_name).is_some()
    }

    /// Whether the request is from a stateless client (no ambient cookie
    /// authority), per `bypass-headers`.
    #[must_use]
    pub fn bypassed(&self, headers: &HeaderMap) -> bool {
        self.config
            .bypass_headers
            .iter()
            .any(|name| headers.contains_key(name.as_str()))
    }

    /// Whether `method` is CSRF-safe (no state change by definition).
    #[must_use]
    pub fn is_safe(method: &Method) -> bool {
        matches!(
            *method,
            Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
        )
    }
}

/// Axum middleware enforcing the double-submit check (ADR-0022 §4).
///
/// Decision table: disabled/safe method → pass; stateless bypass header →
/// pass; no CSRF cookie and no session cookie → pass; session cookie without a
/// matching token → **403**; equal cookie and header → pass.
pub async fn require_csrf(
    State(guard): State<CsrfGuard>,
    req: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !guard.config().enabled || CsrfGuard::is_safe(req.method()) || guard.bypassed(req.headers())
    {
        return Ok(next.run(req).await);
    }

    let Some(cookie) = guard.cookie_token(req.headers()) else {
        // Cookie auth in play without a token is a bug (or an attack): reject.
        // With no session either, this is a stateless request: nothing to protect.
        return if guard.session_present(req.headers()) {
            crate::audit::csrf_rejected("missing-token");
            Err(AppError::Forbidden)
        } else {
            Ok(next.run(req).await)
        };
    };

    let Some(header) = guard.header_token(req.headers()) else {
        crate::audit::csrf_rejected("missing-header");
        return Err(AppError::Forbidden);
    };
    if constant_time_eq(cookie.as_bytes(), header.as_bytes()) {
        Ok(next.run(req).await)
    } else {
        crate::audit::csrf_rejected("token-mismatch");
        Err(AppError::Forbidden)
    }
}

/// Constant-time byte comparison. Length mismatch is public (tokens are fixed
/// length), so only the contents need the constant-time primitive.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}
