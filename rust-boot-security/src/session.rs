//! Browser session authentication (ADR-0022, feature `session`).
//!
//! The session cookie is an **opaque lookup key**, not a credential that
//! carries identity: 244 random bits, resolved through a [`SessionStore`] into
//! a [`Principal`]. The cookie is `HttpOnly`; login rotates the id
//! (fixation defence), logout deletes the row.
//!
//! The two halves are deliberately separate:
//!
//! - [`SessionAuthenticator`] implements [`Authenticator`] and runs per
//!   request (cookie → store → `Principal`), so `require_authenticated`,
//!   `Principal`, `RequireAnyRole`, and `#[pre_authorize]` work unchanged.
//! - [`SessionManager`] is the write half (`create`/`rotate`/`destroy` plus the
//!   `Set-Cookie` strings) that login/logout handlers call.
//!
//! Cookies are terminated here: nothing in this module writes a session value
//! into `RequestContext`/`SecurityContext`, so the outbound client keeps its
//! structural guarantee that cookies are never forwarded (ADR-0006/0012).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use http::header::COOKIE;
use http::HeaderMap;
use rust_boot_core::Config;
use thiserror::Error;

use crate::audit::AuditEvent;
use crate::authn::{AuthError, Authenticator};
use crate::principal::Principal;

/// The config prefix [`SessionConfig::from_config`] reads:
/// `security.session.*` in `application.yml` (or `RUST_BOOT_SECURITY__SESSION__*`).
pub const CONFIG_PREFIX: &str = "security.session";

/// Default session cookie name.
pub const DEFAULT_COOKIE_NAME: &str = "RUST_BOOT_SESSION";

/// Default session lifetime (30 minutes).
pub const DEFAULT_TTL_SECS: u64 = 1800;

/// A stored browser session: an opaque id plus the authenticated principal.
///
/// The id is bearer-equivalent (whoever holds the cookie is the session), so
/// [`fmt::Debug`] masks it. The principal carries no credential and its claims
/// are `None` on this path (ADR-0020).
#[derive(Clone, PartialEq)]
pub struct Session {
    id: String,
    principal: Principal,
    created_at: SystemTime,
    last_seen_at: SystemTime,
    expires_at: SystemTime,
}

impl Session {
    /// Build a session with an absolute expiry of `now + ttl`.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        principal: Principal,
        now: SystemTime,
        ttl: Duration,
    ) -> Self {
        Self {
            id: id.into(),
            principal,
            created_at: now,
            last_seen_at: now,
            expires_at: now + ttl,
        }
    }

    /// The opaque lookup key.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The authenticated identity.
    #[must_use]
    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    /// When the session was created.
    #[must_use]
    pub fn created_at(&self) -> SystemTime {
        self.created_at
    }

    /// When the session was last resolved.
    #[must_use]
    pub fn last_seen_at(&self) -> SystemTime {
        self.last_seen_at
    }

    /// Absolute expiry (creation + TTL). The cookie's `Max-Age` matches it.
    #[must_use]
    pub fn expires_at(&self) -> SystemTime {
        self.expires_at
    }

    /// Whether `now` is at or past the absolute expiry.
    #[must_use]
    pub fn is_expired(&self, now: SystemTime) -> bool {
        now >= self.expires_at
    }

    /// Record a successful resolution. Expiry is absolute, not sliding, so this
    /// never extends the session beyond the cookie's `Max-Age`.
    #[must_use]
    pub fn touched(mut self, now: SystemTime) -> Self {
        self.last_seen_at = now;
        self
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("id", &"****")
            .field("principal", &self.principal)
            .field("created_at", &self.created_at)
            .field("last_seen_at", &self.last_seen_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Why a session store operation failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SessionError {
    /// The store could not be reached or its lock was poisoned.
    #[error("session store unavailable")]
    StoreUnavailable,
    /// A configuration value is unusable (whitespace cookie name, zero TTL,
    /// `SameSite=None` without `Secure`, …).
    #[error("invalid session configuration: {0}")]
    InvalidConfig(&'static str),
    /// A store-specific failure. Never include credential material.
    #[error("session store backend error: {0}")]
    Backend(String),
}

impl SessionError {
    /// Stable machine-readable code for logs and
    /// [`audit`](crate::audit) events (never includes backend messages).
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::StoreUnavailable => "store-unavailable",
            Self::InvalidConfig(_) => "invalid-config",
            Self::Backend(_) => "backend-error",
        }
    }
}

/// Persistence seam for browser sessions (ADR-0022).
///
/// Registered with `ContextBuilder::register_dyn` (ADR-0019), so an app or a
/// test can swap it (`TestApp::replace_dyn`) without touching handlers. The
/// in-memory implementation ships for dev/tests; a SQLx/SeaORM or Redis store
/// implements the same four methods.
///
/// # Contract
/// - `touch` deletes and returns `None` when the session has expired.
/// - Implementations must not hold a lock across an `.await`.
/// - Errors are fail-closed: the authenticator maps them to 401.
#[async_trait]
pub trait SessionStore: Send + Sync + 'static {
    /// Read a session without modifying it.
    async fn load(&self, id: &str) -> Result<Option<Session>, SessionError>;

    /// Insert or replace a session.
    async fn save(&self, session: Session) -> Result<(), SessionError>;

    /// Remove a session (logout, rotation, expiry).
    async fn delete(&self, id: &str) -> Result<(), SessionError>;

    /// Record a successful use. Returns the refreshed session, or `None` when
    /// the id is unknown **or** has expired (expired rows are deleted).
    async fn touch(&self, id: &str, now: SystemTime) -> Result<Option<Session>, SessionError>;
}

/// Process-local session store. Good for development, tests, and single-instance
/// deployments; a multi-instance deployment needs a shared store.
///
/// Interior mutability inside an immutable singleton is the ADR-0008 pattern;
/// no lock is held across an `.await`.
#[derive(Debug, Default)]
pub struct InMemorySessionStore {
    sessions: RwLock<HashMap<String, Session>>,
}

impl InMemorySessionStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored sessions (including not-yet-touched expired rows).
    #[must_use]
    pub fn len(&self) -> usize {
        self.sessions.read().map(|s| s.len()).unwrap_or(0)
    }

    /// Whether the store is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[async_trait]
impl SessionStore for InMemorySessionStore {
    async fn load(&self, id: &str) -> Result<Option<Session>, SessionError> {
        Ok(self
            .sessions
            .read()
            .map_err(|_| SessionError::StoreUnavailable)?
            .get(id)
            .cloned())
    }

    async fn save(&self, session: Session) -> Result<(), SessionError> {
        self.sessions
            .write()
            .map_err(|_| SessionError::StoreUnavailable)?
            .insert(session.id.clone(), session);
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<(), SessionError> {
        self.sessions
            .write()
            .map_err(|_| SessionError::StoreUnavailable)?
            .remove(id);
        Ok(())
    }

    async fn touch(&self, id: &str, now: SystemTime) -> Result<Option<Session>, SessionError> {
        let mut sessions = self
            .sessions
            .write()
            .map_err(|_| SessionError::StoreUnavailable)?;
        match sessions.get(id) {
            Some(session) if session.is_expired(now) => {
                sessions.remove(id);
                Ok(None)
            }
            Some(session) => {
                let session = session.clone().touched(now);
                sessions.insert(id.to_owned(), session.clone());
                Ok(Some(session))
            }
            None => Ok(None),
        }
    }
}

/// `SameSite` attribute for the session/CSRF cookies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SameSite {
    /// Sent on top-level navigations and same-site requests.
    #[default]
    Lax,
    /// Never sent on cross-site requests.
    Strict,
    /// Always sent; requires `Secure` (a startup error otherwise).
    None,
}

impl fmt::Display for SameSite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lax => "Lax",
            Self::Strict => "Strict",
            Self::None => "None",
        })
    }
}

/// Cookie attributes for the session id (ADR-0022 §2).
///
/// `HttpOnly` is not configurable: it is always set. `Secure` defaults to
/// `true`; disable it only for plain-HTTP local development.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCookieConfig {
    /// Cookie name (`RUST_BOOT_SESSION`).
    pub name: String,
    /// Cookie path (`/`).
    pub path: String,
    /// Optional `Domain`; host-only when `None`.
    pub domain: Option<String>,
    /// `Secure` attribute (default `true`).
    pub secure: bool,
    /// `SameSite` attribute (default `Lax`).
    pub same_site: SameSite,
}

impl Default for SessionCookieConfig {
    fn default() -> Self {
        Self {
            name: DEFAULT_COOKIE_NAME.to_owned(),
            path: "/".to_owned(),
            domain: None,
            secure: true,
            same_site: SameSite::Lax,
        }
    }
}

impl SessionCookieConfig {
    /// The session id carried by `Cookie` headers, if present.
    #[must_use]
    pub fn extract_id<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        cookie_value(headers, &self.name)
    }

    /// The `Set-Cookie` value that establishes the session.
    #[must_use]
    pub fn set_cookie(&self, id: &str, max_age: Duration) -> String {
        set_cookie(
            &self.name,
            id,
            &self.path,
            self.domain.as_deref(),
            Some(max_age),
            self.secure,
            true,
            self.same_site,
        )
    }

    /// The `Set-Cookie` value that removes the session.
    #[must_use]
    pub fn clear_cookie(&self) -> String {
        set_cookie(
            &self.name,
            "",
            &self.path,
            self.domain.as_deref(),
            Some(Duration::ZERO),
            self.secure,
            true,
            self.same_site,
        )
    }
}

/// `security.session.*` configuration (ADR-0022).
///
/// Plain serde (no `#[config]` macro): `deny_unknown_fields`, so a typo aborts
/// startup instead of silently using the default. The section is required when
/// [`from_config`](Self::from_config) is used; [`Default`] covers programmatic
/// construction.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct SessionConfig {
    /// Session cookie name.
    pub cookie_name: String,
    /// Session cookie path.
    pub cookie_path: String,
    /// Optional cookie domain.
    pub cookie_domain: Option<String>,
    /// `Secure` attribute. Default `true`; `false` only for local HTTP dev.
    pub secure: bool,
    /// `SameSite` attribute.
    pub same_site: SameSite,
    /// Session lifetime in seconds (also the cookie `Max-Age`).
    pub ttl_secs: u64,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            cookie_name: DEFAULT_COOKIE_NAME.to_owned(),
            cookie_path: "/".to_owned(),
            cookie_domain: None,
            secure: true,
            same_site: SameSite::Lax,
            ttl_secs: DEFAULT_TTL_SECS,
        }
    }
}

impl SessionConfig {
    /// Bind `security.session.*` from merged config.
    ///
    /// The section must exist (same strictness as `security.jwt`): a
    /// `deny_unknown_fields` struct should not silently fall back to defaults
    /// because of a typo.
    pub fn from_config(config: &Config) -> Result<Self, rust_boot_core::ConfigError> {
        config.extract_prefix(CONFIG_PREFIX)
    }

    /// Validate the values used to build cookies.
    pub fn validate(&self) -> Result<(), SessionError> {
        if !is_token(&self.cookie_name) {
            return Err(SessionError::InvalidConfig("cookie-name"));
        }
        if !is_path(&self.cookie_path) {
            return Err(SessionError::InvalidConfig("cookie-path"));
        }
        if self
            .cookie_domain
            .as_deref()
            .is_some_and(|d| d.is_empty() || d.chars().any(|c| c.is_control() || c == ';'))
        {
            return Err(SessionError::InvalidConfig("cookie-domain"));
        }
        if self.ttl_secs == 0 {
            return Err(SessionError::InvalidConfig("ttl-secs"));
        }
        if self.same_site == SameSite::None && !self.secure {
            return Err(SessionError::InvalidConfig(
                "same-site=none requires secure=true",
            ));
        }
        Ok(())
    }

    /// The cookie half of this config.
    #[must_use]
    pub fn cookie_config(&self) -> SessionCookieConfig {
        SessionCookieConfig {
            name: self.cookie_name.clone(),
            path: self.cookie_path.clone(),
            domain: self.cookie_domain.clone(),
            secure: self.secure,
            same_site: self.same_site,
        }
    }

    /// The configured lifetime.
    #[must_use]
    pub fn ttl(&self) -> Duration {
        Duration::from_secs(self.ttl_secs)
    }
}

/// The write half of session authentication: issue, rotate, and destroy ids and
/// render the matching `Set-Cookie` values. Login/logout handlers own this;
/// [`SessionAuthenticator`] owns the read half.
#[derive(Clone)]
pub struct SessionManager {
    store: Arc<dyn SessionStore>,
    cookies: SessionCookieConfig,
    ttl: Duration,
}

impl SessionManager {
    /// Build from an explicit store, cookie config, and lifetime.
    #[must_use]
    pub fn new(store: Arc<dyn SessionStore>, cookies: SessionCookieConfig, ttl: Duration) -> Self {
        Self {
            store,
            cookies,
            ttl,
        }
    }

    /// Build from `security.session.*`.
    pub fn from_config(
        store: Arc<dyn SessionStore>,
        config: &SessionConfig,
    ) -> Result<Self, SessionError> {
        config.validate()?;
        Ok(Self::new(store, config.cookie_config(), config.ttl()))
    }

    /// The cookie attributes in use.
    #[must_use]
    pub fn cookie_config(&self) -> &SessionCookieConfig {
        &self.cookies
    }

    /// The configured lifetime.
    #[must_use]
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// The session id presented by the request, if any.
    #[must_use]
    pub fn id_from_headers<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        self.cookies.extract_id(headers)
    }

    /// Create a new session for `principal` and return its id.
    pub async fn create(&self, principal: Principal) -> Result<String, SessionError> {
        let subject = principal.subject().to_owned();
        match self.issue(principal).await {
            Ok(id) => {
                crate::audit::session_created(&subject);
                Ok(id)
            }
            Err(error) => {
                crate::audit::session_store_failed(
                    AuditEvent::SessionCreated,
                    error.code(),
                    Some(&subject),
                );
                Err(error)
            }
        }
    }

    /// Insert a fresh id for `principal` (shared by create/rotate).
    async fn issue(&self, principal: Principal) -> Result<String, SessionError> {
        let id = new_token();
        let session = Session::new(id.clone(), principal, SystemTime::now(), self.ttl);
        self.store.save(session).await?;
        Ok(id)
    }

    /// Delete any id the client presented, then create a fresh one
    /// (session-fixation defence: login never keeps a pre-set id).
    pub async fn rotate(
        &self,
        old_id: Option<&str>,
        principal: Principal,
    ) -> Result<String, SessionError> {
        if let Some(old_id) = old_id {
            if let Err(error) = self.store.delete(old_id).await {
                crate::audit::session_store_failed(
                    AuditEvent::SessionRotated,
                    error.code(),
                    Some(principal.subject()),
                );
                return Err(error);
            }
        }
        let subject = principal.subject().to_owned();
        match self.issue(principal).await {
            Ok(id) => {
                crate::audit::session_rotated(&subject);
                Ok(id)
            }
            Err(error) => {
                crate::audit::session_store_failed(
                    AuditEvent::SessionRotated,
                    error.code(),
                    Some(&subject),
                );
                Err(error)
            }
        }
    }

    /// Delete a session (logout).
    pub async fn destroy(&self, id: &str) -> Result<(), SessionError> {
        match self.store.delete(id).await {
            Ok(()) => {
                crate::audit::session_destroyed();
                Ok(())
            }
            Err(error) => {
                crate::audit::session_store_failed(
                    AuditEvent::SessionDestroyed,
                    error.code(),
                    None,
                );
                Err(error)
            }
        }
    }

    /// `Set-Cookie` value establishing the session.
    #[must_use]
    pub fn cookie_header(&self, id: &str) -> String {
        self.cookies.set_cookie(id, self.ttl)
    }

    /// `Set-Cookie` value clearing the session.
    #[must_use]
    pub fn clear_cookie(&self) -> String {
        self.cookies.clear_cookie()
    }
}

/// The read half: resolves the session cookie into a [`Principal`] per request.
///
/// Registered as `Arc<dyn Authenticator>` state for
/// [`require_authenticated`](crate::middleware::require_authenticated). A
/// missing cookie is 401 `Missing`; an unknown/expired id is 401; a store
/// failure is 401 (fail closed).
#[derive(Clone)]
pub struct SessionAuthenticator {
    store: Arc<dyn SessionStore>,
    cookies: SessionCookieConfig,
}

impl SessionAuthenticator {
    /// Build from an explicit store and cookie config.
    #[must_use]
    pub fn new(store: Arc<dyn SessionStore>, cookies: SessionCookieConfig) -> Self {
        Self { store, cookies }
    }

    /// Build from `security.session.*`.
    pub fn from_config(
        store: Arc<dyn SessionStore>,
        config: &SessionConfig,
    ) -> Result<Self, SessionError> {
        config.validate()?;
        Ok(Self::new(store, config.cookie_config()))
    }
}

#[async_trait]
impl Authenticator for SessionAuthenticator {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<Principal, AuthError> {
        let id = self.cookies.extract_id(headers).ok_or(AuthError::Missing)?;
        match self.store.touch(id, SystemTime::now()).await {
            Ok(Some(session)) => Ok(session.principal().clone()),
            Ok(None) => Err(AuthError::InvalidToken),
            Err(_) => Err(AuthError::SessionStoreUnavailable),
        }
    }
}

/// A fresh 244-bit token: two UUIDv4 values in simple hex (64 characters).
/// Used for session ids and CSRF tokens; never derived from identity.
pub(crate) fn new_token() -> String {
    let a = uuid::Uuid::new_v4().simple();
    let b = uuid::Uuid::new_v4().simple();
    format!("{a}{b}")
}

/// One cookie value from any `Cookie` header (case-sensitive name, per RFC 6265).
pub(crate) fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|raw| raw.split(';'))
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| (key.trim() == name).then(|| value.trim().trim_matches('"')))
}

// Eight arguments is the point: one cookie attribute per parameter, so a
// caller cannot forget `HttpOnly` or `Secure` by omission from a builder.
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_cookie(
    name: &str,
    value: &str,
    path: &str,
    domain: Option<&str>,
    max_age: Option<Duration>,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
) -> String {
    let mut cookie = format!("{name}={value}; Path={path}");
    if let Some(domain) = domain {
        cookie.push_str("; Domain=");
        cookie.push_str(domain);
    }
    if let Some(age) = max_age {
        cookie.push_str("; Max-Age=");
        cookie.push_str(&age.as_secs().to_string());
    }
    if http_only {
        cookie.push_str("; HttpOnly");
    }
    if secure {
        cookie.push_str("; Secure");
    }
    cookie.push_str("; SameSite=");
    cookie.push_str(&same_site.to_string());
    cookie
}

/// RFC 6265 cookie-name token (the characters browsers accept).
pub(crate) fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'_' | b'-'
                        | b'.'
                        | b'!'
                        | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'^'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn is_path(value: &str) -> bool {
    value.starts_with('/') && !value.chars().any(|c| c.is_control() || c == ';')
}
