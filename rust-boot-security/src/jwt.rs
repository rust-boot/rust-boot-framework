//! JWT authentication: configuration, verification, and JWKS key resolution
//! (ADR-0020; `jwt` feature, with `jwks-url` gated behind `jwt-jwks`).
//!
//! The authenticator is deliberately strict:
//!
//! - the header `alg` is checked against a configured allow-list **before**
//!   verification (`none` is always rejected);
//! - signature, `exp`/`nbf` (with leeway), `iss`, `aud`, and required claims
//!   are validated by `jsonwebtoken`;
//! - roles/authorities are read only from configured claims, never from a
//!   request header or body;
//! - a token with no roles/scope claim at all is rejected (401), while a valid
//!   principal whose roles are empty is returned and denied later (403).
//!
//! Key material is chosen by `JwtConfig::key_source`: exactly one of
//! `jwks-url`, `public-key` (PEM, hard-codeable in `application.yml` — it is
//! public), or `secret` (HS*, development/tests only). Configuring zero or
//! several sources fails at startup instead of silently preferring one.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use http::header::AUTHORIZATION;
use http::HeaderMap;
use jsonwebtoken::errors::ErrorKind;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, Algorithm, AlgorithmFamily, DecodingKey, Validation};
use rust_boot_core::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;

use crate::authn::{AuthError, Authenticator};
use crate::bearer::Bearer;
use crate::principal::{ClaimLogPolicy, Claims, Principal, Role};

/// The config prefix [`JwtConfig::from_config`] reads:
/// `security.jwt.*` in `application.yml` (or `RUST_BOOT_SECURITY__JWT__*`).
pub const CONFIG_PREFIX: &str = "security.jwt";

/// Claims that `jsonwebtoken` can enforce through
/// [`Validation::required_spec_claims`]. Anything else in
/// [`JwtConfig::required_claims`] is a startup error, not a silent no-op.
const KNOWN_REQUIRED_CLAIMS: &[&str] = &["exp", "nbf", "aud", "iss", "sub"];

/// `security.jwt.*` — bound by [`JwtConfig::from_config`].
///
/// Plain serde (no `#[config]` macro), so keys are the kebab-case names below;
/// the section is `deny_unknown_fields`: a typo aborts startup instead of
/// binding to nothing (the same rule as the framework-owned sections).
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct JwtConfig {
    /// Expected `iss`. Recommended: without it, tokens from any issuer signed
    /// by the same key are accepted.
    pub issuer: Option<String>,
    /// Expected `aud`. Recommended for multi-service deployments.
    pub audience: Option<String>,
    /// Claim holding role names (array of strings or a single string). Empty
    /// disables the role claim.
    pub roles_claim: String,
    /// Claim holding authorities/scopes (array or space-delimited string).
    /// `None` disables the scope claim.
    pub scope_claim: Option<String>,
    /// Algorithms the verifier will accept. The token's `alg` must be in this
    /// list; `none` is never accepted.
    pub algorithms: Vec<String>,
    /// Clock skew allowance for `exp`/`nbf`, in seconds.
    pub leeway_secs: u64,
    /// Claims that must be present. Subset of `exp`, `nbf`, `aud`, `iss`,
    /// `sub`; empty disables the required-claim check.
    pub required_claims: Vec<String>,
    /// Claim names whose values may appear in logs. Empty (the default) means
    /// every claim value is redacted in `Claims`' `Debug` output.
    pub loggable_claims: Vec<String>,
    /// Claim names that are always redacted in logs, even when listed in
    /// `loggable_claims` (the deny-list wins).
    pub sensitive_claims: Vec<String>,

    // ---- key source (exactly one) ----
    /// JWKS endpoint, e.g. `https://idp.example.com/.well-known/jwks.json`.
    /// Requires the `jwt-jwks` feature (or an injected
    /// [`JwksSource`](JwtAuthenticator::with_jwks_source)).
    pub jwks_url: Option<String>,
    /// How long a fetched JWKS is considered fresh, in seconds.
    pub jwks_cache_ttl_secs: u64,
    /// Floor between JWKS fetches (rotation still works; a hostile `kid`
    /// cannot turn every request into an outbound fetch).
    pub jwks_min_refresh_secs: u64,
    /// PEM-encoded public key (RSA/EC/Ed25519), hard-codeable in
    /// `application.yml` because it is **public**.
    pub public_key: Option<String>,
    /// HMAC secret (HS256/384/512) — development and tests only. Held as a
    /// [`SecretString`]: redacted `Debug`, never serialized (ADR-0013).
    pub secret: Option<SecretString>,
}

impl Default for JwtConfig {
    fn default() -> Self {
        Self {
            issuer: None,
            audience: None,
            roles_claim: "roles".to_owned(),
            scope_claim: None,
            algorithms: vec!["RS256".to_owned()],
            leeway_secs: 60,
            required_claims: vec!["exp".to_owned(), "sub".to_owned()],
            loggable_claims: Vec::new(),
            sensitive_claims: Vec::new(),
            jwks_url: None,
            jwks_cache_ttl_secs: 3600,
            jwks_min_refresh_secs: 60,
            public_key: None,
            secret: None,
        }
    }
}

/// The single key source selected by [`JwtConfig`]. Not `Clone` because the
/// HMAC secret is a [`SecretString`] and the JWKS variant carries a cache.
#[derive(Debug)]
enum KeySource {
    Jwks {
        url: String,
        cache_ttl: Duration,
        min_refresh: Duration,
    },
    PublicKey(String),
    Secret(SecretString),
}

/// Why a [`JwtAuthenticator`] could not be built. These are **startup**
/// failures (bad configuration, unreadable key), not request-time 401s.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum JwtInitError {
    /// None of `jwks-url`, `public-key`, `secret` is set.
    #[error("security.jwt: no key source configured (set exactly one of `jwks-url`, `public-key`, `secret`)")]
    NoKeySource,
    /// More than one key source is set; refusing to guess which wins.
    #[error("security.jwt: ambiguous key source (`{0}` set); configure exactly one")]
    AmbiguousKeySource(String),
    /// `algorithms` was empty.
    #[error("security.jwt: `algorithms` must not be empty")]
    NoAlgorithms,
    /// An algorithm name is not understood by `jsonwebtoken`.
    #[error("security.jwt: unknown algorithm `{0}`")]
    UnknownAlgorithm(String),
    /// A required claim is not one `jsonwebtoken` can enforce.
    #[error(
        "security.jwt: unknown required claim `{0}` (expected one of exp, nbf, aud, iss, sub)"
    )]
    UnknownRequiredClaim(String),
    /// Allowed algorithms span more than one key family, but one static key
    /// was configured.
    #[error("security.jwt: static key cannot serve several algorithm families ({0})")]
    MixedKeyFamilies(String),
    /// The configured key kind does not match the algorithm family.
    #[error("security.jwt: `{0}` cannot be used with the `{1:?}` algorithm family")]
    KeyAlgorithmMismatch(&'static str, AlgorithmFamily),
    /// The PEM could not be parsed as the public key for the configured family.
    #[error("security.jwt: invalid `public-key` PEM")]
    InvalidPublicKey,
    /// The HMAC secret could not be used as a key (e.g. empty).
    #[error("security.jwt: invalid `secret`")]
    InvalidSecret,
    /// JWKS serves public keys only; HMAC is not a valid combination.
    #[error("security.jwt: `jwks-url` requires asymmetric algorithms (no HS*)")]
    JwksRequiresAsymmetric,
    /// `jwks-url` is set but the `jwt-jwks` feature (or an injected source) is
    /// missing.
    #[error("security.jwt: `jwks-url` needs the `jwt-jwks` feature or `with_jwks_source`")]
    JwksRequiresFeature,
    /// `jwks-url` is empty, or `jwks-min-refresh-secs` is zero.
    #[error("security.jwt: invalid value for `{0}`")]
    InvalidValue(&'static str),
    /// The section could not be read from the merged config.
    #[error("security.jwt: cannot read config: {0}")]
    Config(String),
    /// The HTTP client for JWKS could not be built.
    #[cfg(feature = "jwt-jwks")]
    #[error("security.jwt: cannot build the JWKS HTTP client: {0}")]
    HttpClient(String),
}

impl JwtConfig {
    /// Read `security.jwt` from a merged [`rust_boot_core::Config`].
    ///
    /// Fails when the section is absent — an authenticator must not be
    /// constructed from defaults that would trust nothing (or worse, trust
    /// everything). Call this only when the app actually enables JWT auth.
    pub fn from_config(config: &rust_boot_core::Config) -> Result<Self, JwtInitError> {
        // `#[serde(default)]` would happily produce an all-default struct for
        // a missing section; require the section to exist so a typo cannot
        // silently turn JWT auth into "no key source".
        config
            .figment()
            .find_value(CONFIG_PREFIX)
            .map_err(|_| JwtInitError::Config(format!("missing `{CONFIG_PREFIX}` section")))?;
        config
            .extract_prefix::<Self>(CONFIG_PREFIX)
            .map_err(|e| JwtInitError::Config(e.to_string()))
    }

    fn key_source(&self) -> Result<KeySource, JwtInitError> {
        let mut configured = Vec::new();
        if self.jwks_url.is_some() {
            configured.push("jwks-url");
        }
        if self.public_key.is_some() {
            configured.push("public-key");
        }
        if self.secret.is_some() {
            configured.push("secret");
        }
        match configured.as_slice() {
            [] => Err(JwtInitError::NoKeySource),
            [only] => match *only {
                "jwks-url" => {
                    let url = self.jwks_url.clone().unwrap_or_default();
                    if url.trim().is_empty() {
                        return Err(JwtInitError::InvalidValue("jwks-url"));
                    }
                    if self.jwks_min_refresh_secs == 0 {
                        return Err(JwtInitError::InvalidValue("jwks-min-refresh-secs"));
                    }
                    Ok(KeySource::Jwks {
                        url,
                        cache_ttl: Duration::from_secs(self.jwks_cache_ttl_secs),
                        min_refresh: Duration::from_secs(self.jwks_min_refresh_secs),
                    })
                }
                "public-key" => Ok(KeySource::PublicKey(
                    self.public_key.clone().unwrap_or_default(),
                )),
                _ => Ok(KeySource::Secret(
                    self.secret.clone().expect("checked by `configured`"),
                )),
            },
            _ => Err(JwtInitError::AmbiguousKeySource(configured.join(", "))),
        }
    }
}

/// Verifies bearer JWTs and maps their claims into a [`Principal`]
/// (ADR-0020).
///
/// Build once at startup (it compiles the allowed-algorithm set and, for
/// `jwks-url`, initializes the key cache), wrap in `Arc`, and share it across
/// requests:
///
/// ```ignore
/// let auth = Arc::new(JwtAuthenticator::from_config(&config)?);
/// let router = Router::new()
///     .route("/acme/orders", get(list_orders))
///     .route_layer(middleware::from_fn_with_state(
///         auth,
///         rust_boot_security::middleware::require_authenticated,
///     ));
/// ```
pub struct JwtAuthenticator {
    key: KeyMaterial,
    validations: HashMap<Algorithm, Validation>,
    roles_claim: Option<String>,
    scope_claim: Option<String>,
    claim_log: Arc<ClaimLogPolicy>,
}

enum KeyMaterial {
    Static(DecodingKey),
    Jwks(JwksCache),
}

impl JwtAuthenticator {
    /// Build from typed config, using the default JWKS fetcher when
    /// `jwks-url` is set (requires the `jwt-jwks` feature).
    pub fn new(config: JwtConfig) -> Result<Self, JwtInitError> {
        Self::build(config, None)
    }

    /// Build from typed config with an application-supplied JWKS source.
    ///
    /// Useful for an mTLS client, an in-memory/static set in tests, or a
    /// shared cache. The source is only consulted when `jwks-url` is set.
    pub fn with_jwks_source(
        config: JwtConfig,
        source: Arc<dyn JwksSource>,
    ) -> Result<Self, JwtInitError> {
        Self::build(config, Some(source))
    }

    /// Read `security.jwt` from config and build the authenticator.
    pub fn from_config(config: &rust_boot_core::Config) -> Result<Self, JwtInitError> {
        Self::new(JwtConfig::from_config(config)?)
    }

    fn build(
        config: JwtConfig,
        jwks_source: Option<Arc<dyn JwksSource>>,
    ) -> Result<Self, JwtInitError> {
        let algorithms = parse_algorithms(&config.algorithms)?;

        for claim in &config.required_claims {
            if !KNOWN_REQUIRED_CLAIMS.contains(&claim.as_str()) {
                return Err(JwtInitError::UnknownRequiredClaim(claim.clone()));
            }
        }

        let key = match config.key_source()? {
            KeySource::Secret(secret) => {
                if algorithms
                    .iter()
                    .any(|alg| alg.family() != AlgorithmFamily::Hmac)
                {
                    return Err(JwtInitError::KeyAlgorithmMismatch(
                        "secret",
                        AlgorithmFamily::Hmac,
                    ));
                }
                KeyMaterial::Static(
                    DecodingKey::from_secret(secret.expose_secret().as_bytes())
                        .map_err(|_| JwtInitError::InvalidSecret)?,
                )
            }
            KeySource::PublicKey(pem) => {
                let family = single_family(&algorithms)?;
                if family == AlgorithmFamily::Hmac {
                    return Err(JwtInitError::KeyAlgorithmMismatch(
                        "public-key",
                        AlgorithmFamily::Hmac,
                    ));
                }
                KeyMaterial::Static(decode_public_key(pem.as_bytes(), family)?)
            }
            KeySource::Jwks {
                url,
                cache_ttl,
                min_refresh,
            } => {
                if algorithms
                    .iter()
                    .any(|alg| alg.family() == AlgorithmFamily::Hmac)
                {
                    return Err(JwtInitError::JwksRequiresAsymmetric);
                }
                let source = match jwks_source {
                    Some(source) => source,
                    None => default_jwks_source(url)?,
                };
                KeyMaterial::Jwks(JwksCache::new(source, cache_ttl, min_refresh))
            }
        };

        let validations = algorithms
            .iter()
            .map(|alg| {
                let mut validation = Validation::new(*alg);
                validation.leeway = config.leeway_secs;
                match &config.audience {
                    Some(audience) => validation.set_audience(std::slice::from_ref(audience)),
                    // jsonwebtoken rejects *any* `aud` claim when
                    // `validate_aud` is true but no expected audience is set
                    // (`validation.rs`: `(Parsed(_), None) => InvalidAudience`).
                    // Real IdP tokens (Keycloak always) carry `aud`, so the
                    // un-configured default must mean "do not validate the
                    // audience" — the same default as Spring's Nimbus decoder.
                    None => validation.validate_aud = false,
                }
                if let Some(issuer) = &config.issuer {
                    validation.set_issuer(std::slice::from_ref(issuer));
                }
                if config.required_claims.is_empty() {
                    validation.required_spec_claims.clear();
                } else {
                    validation.set_required_spec_claims(&config.required_claims);
                }
                (*alg, validation)
            })
            .collect();

        Ok(Self {
            key,
            validations,
            roles_claim: non_empty(config.roles_claim),
            scope_claim: config.scope_claim.and_then(non_empty),
            claim_log: Arc::new(ClaimLogPolicy::new(
                config.loggable_claims,
                config.sensitive_claims,
            )),
        })
    }

    /// Verify a raw JWT (no `Authorization` header parsing) and return the
    /// mapped [`Principal`], carrying the verified claims
    /// ([`Principal::claims`]) with `sub` mirrored into the map. Exposed for
    /// non-HTTP callers and tests.
    pub async fn authenticate_token(&self, token: &str) -> Result<Principal, AuthError> {
        let declared_alg = header_algorithm(token)?;
        if declared_alg.eq_ignore_ascii_case("none") {
            return Err(AuthError::UnsupportedAlgorithm);
        }

        let header = decode_header(token).map_err(map_jwt_error)?;
        if !self.validations.contains_key(&header.alg) {
            return Err(AuthError::UnsupportedAlgorithm);
        }
        let validation = self
            .validations
            .get(&header.alg)
            .expect("contains_key checked above");

        let key = self.resolve_key(header.kid.as_deref()).await?;
        let data = decode::<JwtClaims>(token, &key, validation).map_err(map_jwt_error)?;
        let claims = data.claims;

        let subject = claims
            .sub
            .ok_or_else(|| AuthError::MissingClaim("sub".to_owned()))?;

        let (roles, saw_roles) = collect_claim(&claims.extra, self.roles_claim.as_deref())?;
        let (authorities, saw_scope) = collect_claim(&claims.extra, self.scope_claim.as_deref())?;
        if !saw_roles && !saw_scope {
            return Err(AuthError::MissingRoles);
        }

        // `sub` is a dedicated field on `JwtClaims`, so it is absent from the
        // flattened map; mirror it back so `claims["sub"]` and
        // `principal.subject()` agree.
        let mut verified = claims.extra;
        verified.insert("sub".to_owned(), Value::String(subject.clone()));

        Ok(Principal::new(subject, roles, authorities)
            .with_claims(Claims::new(verified, Arc::clone(&self.claim_log))))
    }

    async fn resolve_key(&self, kid: Option<&str>) -> Result<DecodingKey, AuthError> {
        match &self.key {
            KeyMaterial::Static(key) => Ok(key.clone()),
            KeyMaterial::Jwks(cache) => cache.decoding_key(kid).await,
        }
    }
}

#[async_trait]
impl Authenticator for JwtAuthenticator {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<Principal, AuthError> {
        let raw = headers
            .get(AUTHORIZATION)
            .ok_or(AuthError::Missing)?
            .to_str()
            .map_err(|_| AuthError::Malformed)?;
        let bearer = Bearer::from_header_value(raw)?;
        self.authenticate_token(bearer.token()).await
    }
}

// ---------------------------------------------------------------- claims

#[derive(Debug, Deserialize)]
struct JwtClaims {
    #[serde(default)]
    sub: Option<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

/// Read a configured claim. Returns `(grants, present)` so the caller can
/// distinguish "claim absent" (401 `MissingRoles`) from "claim empty"
/// (authenticated principal, denied later with 403).
fn collect_claim(
    claims: &serde_json::Map<String, Value>,
    name: Option<&str>,
) -> Result<(Vec<Role>, bool), AuthError> {
    let Some(name) = name else {
        return Ok((Vec::new(), false));
    };
    let Some(value) = claims.get(name) else {
        return Ok((Vec::new(), false));
    };
    let mut grants = Vec::new();
    collect_grants(value, &mut grants)?;
    Ok((grants, true))
}

fn collect_grants(value: &Value, out: &mut Vec<Role>) -> Result<(), AuthError> {
    match value {
        Value::String(raw) => {
            // Space-delimited scopes (OAuth2) are the common single-string form.
            for part in raw.split_whitespace() {
                out.push(Role::parse(part).map_err(|_| AuthError::InvalidClaims)?);
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                let Value::String(raw) = item else {
                    return Err(AuthError::InvalidClaims);
                };
                out.push(Role::parse(raw).map_err(|_| AuthError::InvalidClaims)?);
            }
            Ok(())
        }
        Value::Null => Ok(()),
        _ => Err(AuthError::InvalidClaims),
    }
}

// ---------------------------------------------------------------- helpers

fn non_empty(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value)
}

fn parse_algorithms(raw: &[String]) -> Result<Vec<Algorithm>, JwtInitError> {
    let mut algorithms = Vec::new();
    for name in raw {
        let alg = Algorithm::from_str(name.trim())
            .map_err(|_| JwtInitError::UnknownAlgorithm(name.clone()))?;
        if !algorithms.contains(&alg) {
            algorithms.push(alg);
        }
    }
    if algorithms.is_empty() {
        return Err(JwtInitError::NoAlgorithms);
    }
    Ok(algorithms)
}

fn single_family(algorithms: &[Algorithm]) -> Result<AlgorithmFamily, JwtInitError> {
    let family = algorithms[0].family();
    if algorithms.iter().any(|alg| alg.family() != family) {
        let names: Vec<&str> = algorithms.iter().map(algorithm_name).collect();
        return Err(JwtInitError::MixedKeyFamilies(names.join(", ")));
    }
    Ok(family)
}

fn algorithm_name(alg: &Algorithm) -> &'static str {
    match alg {
        Algorithm::HS256 => "HS256",
        Algorithm::HS384 => "HS384",
        Algorithm::HS512 => "HS512",
        Algorithm::ES256 => "ES256",
        Algorithm::ES384 => "ES384",
        Algorithm::RS256 => "RS256",
        Algorithm::RS384 => "RS384",
        Algorithm::RS512 => "RS512",
        Algorithm::PS256 => "PS256",
        Algorithm::PS384 => "PS384",
        Algorithm::PS512 => "PS512",
        Algorithm::EdDSA => "EdDSA",
        _ => "unknown",
    }
}

fn decode_public_key(pem: &[u8], family: AlgorithmFamily) -> Result<DecodingKey, JwtInitError> {
    match family {
        AlgorithmFamily::Rsa => DecodingKey::from_rsa_pem(pem),
        AlgorithmFamily::Ec => DecodingKey::from_ec_pem(pem),
        AlgorithmFamily::Ed => DecodingKey::from_ed_pem(pem),
        AlgorithmFamily::Hmac => {
            return Err(JwtInitError::KeyAlgorithmMismatch(
                "public-key",
                AlgorithmFamily::Hmac,
            ))
        }
    }
    .map_err(|_| JwtInitError::InvalidPublicKey)
}

/// Parse `alg` from the JOSE header *without* verifying anything, so an
/// `alg: none` token is rejected with a precise error instead of whatever the
/// header deserializer reports.
fn header_algorithm(token: &str) -> Result<String, AuthError> {
    use base64::Engine;

    let segment = token.split('.').next().ok_or(AuthError::Malformed)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(segment)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(segment))
        .map_err(|_| AuthError::Malformed)?;
    let header: Value = serde_json::from_slice(&bytes).map_err(|_| AuthError::Malformed)?;
    match header.get("alg") {
        Some(Value::String(alg)) => Ok(alg.clone()),
        Some(_) => Err(AuthError::Malformed),
        None => Err(AuthError::UnsupportedAlgorithm),
    }
}

fn map_jwt_error(err: jsonwebtoken::errors::Error) -> AuthError {
    match err.kind() {
        ErrorKind::ExpiredSignature => AuthError::Expired,
        ErrorKind::ImmatureSignature => AuthError::NotYetValid,
        ErrorKind::InvalidSignature
        | ErrorKind::InvalidEcdsaKey
        | ErrorKind::InvalidEddsaKey
        | ErrorKind::InvalidRsaKey(_) => AuthError::InvalidSignature,
        ErrorKind::InvalidIssuer => AuthError::InvalidIssuer,
        ErrorKind::InvalidAudience => AuthError::InvalidAudience,
        ErrorKind::InvalidAlgorithm
        | ErrorKind::UnsupportedAlgorithm
        | ErrorKind::InvalidAlgorithmName
        | ErrorKind::MissingAlgorithm => AuthError::UnsupportedAlgorithm,
        ErrorKind::MissingRequiredClaim(claim) => AuthError::MissingClaim(claim.clone()),
        ErrorKind::InvalidSubject => AuthError::MissingClaim("sub".to_owned()),
        ErrorKind::InvalidClaimFormat(_) => AuthError::InvalidClaims,
        _ => AuthError::InvalidToken,
    }
}

#[cfg(feature = "jwt-jwks")]
fn default_jwks_source(url: String) -> Result<Arc<dyn JwksSource>, JwtInitError> {
    Ok(Arc::new(HttpJwksSource::new(url)?))
}

#[cfg(not(feature = "jwt-jwks"))]
fn default_jwks_source(_url: String) -> Result<Arc<dyn JwksSource>, JwtInitError> {
    Err(JwtInitError::JwksRequiresFeature)
}

// ---------------------------------------------------------------- JWKS

/// A source of public keys, fetched lazily and cached by
/// [`JwtAuthenticator`]. Implement this to plug in a custom HTTP client, a
/// pre-loaded set, or a test double.
#[async_trait]
pub trait JwksSource: Send + Sync + 'static {
    /// Fetch the current key set. The error is diagnostic only — callers
    /// surface [`AuthError::JwksUnavailable`].
    async fn fetch(&self) -> Result<JwkSet, String>;
}

struct JwksCache {
    source: Arc<dyn JwksSource>,
    ttl: Duration,
    min_refresh: Duration,
    state: tokio::sync::RwLock<JwksState>,
}

#[derive(Default)]
struct JwksState {
    keys: Option<JwkSet>,
    fetched_at: Option<Instant>,
    last_attempt: Option<Instant>,
}

impl JwksCache {
    fn new(source: Arc<dyn JwksSource>, ttl: Duration, min_refresh: Duration) -> Self {
        Self {
            source,
            ttl,
            min_refresh,
            state: tokio::sync::RwLock::new(JwksState::default()),
        }
    }

    async fn decoding_key(&self, kid: Option<&str>) -> Result<DecodingKey, AuthError> {
        let (cached, refresh_due) = {
            let state = self.state.read().await;
            (pick_key(&state, kid)?, self.needs_refresh(&state, kid))
        };

        if !refresh_due {
            return cached.ok_or_else(|| missing_key(kid));
        }

        match self.refresh().await {
            Ok(()) => {
                let state = self.state.read().await;
                pick_key(&state, kid)?.ok_or_else(|| missing_key(kid))
            }
            // Availability over freshness: a still-valid cached key beats a
            // 401 for every request while the IdP is down.
            Err(err) => cached.ok_or(err),
        }
    }

    fn needs_refresh(&self, state: &JwksState, kid: Option<&str>) -> bool {
        let may_refresh = state
            .last_attempt
            .is_none_or(|at| at.elapsed() >= self.min_refresh);
        if !may_refresh {
            return false;
        }
        let stale = state.fetched_at.is_none_or(|at| at.elapsed() >= self.ttl);
        let missing = match (&state.keys, kid) {
            (Some(set), Some(kid)) => set.find(kid).is_none(),
            (Some(set), None) => set.keys.len() != 1,
            (None, _) => true,
        };
        stale || missing
    }

    async fn refresh(&self) -> Result<(), AuthError> {
        {
            let mut state = self.state.write().await;
            if state
                .last_attempt
                .is_some_and(|at| at.elapsed() < self.min_refresh)
            {
                return Ok(());
            }
            // Stamp before the fetch so concurrent misses collapse into at
            // most one outbound request per `min_refresh`.
            state.last_attempt = Some(Instant::now());
        }

        let keys = self
            .source
            .fetch()
            .await
            .map_err(|_| AuthError::JwksUnavailable)?;

        let mut state = self.state.write().await;
        state.keys = Some(keys);
        state.fetched_at = Some(Instant::now());
        Ok(())
    }
}

fn pick_key(state: &JwksState, kid: Option<&str>) -> Result<Option<DecodingKey>, AuthError> {
    let Some(set) = &state.keys else {
        return Ok(None);
    };
    let jwk = match kid {
        Some(kid) => match set.find(kid) {
            Some(jwk) => jwk,
            None => return Ok(None),
        },
        None => match set.keys.as_slice() {
            [only] => only,
            // Without a `kid`, a multi-key set is ambiguous — refuse rather
            // than try every key (which would be an oracle for signature
            // probing and hides rotation bugs).
            _ => return Err(AuthError::MissingKeyId),
        },
    };
    DecodingKey::from_jwk(jwk)
        .map(Some)
        .map_err(|_| AuthError::UnsupportedAlgorithm)
}

fn missing_key(kid: Option<&str>) -> AuthError {
    if kid.is_some() {
        AuthError::UnknownKeyId
    } else {
        AuthError::MissingKeyId
    }
}

/// The default JWKS fetcher: `reqwest` + rustls, 5 s timeout, JSON body.
#[cfg(feature = "jwt-jwks")]
pub struct HttpJwksSource {
    client: reqwest::Client,
    url: String,
}

#[cfg(feature = "jwt-jwks")]
impl HttpJwksSource {
    /// Build a fetcher for `url`.
    pub fn new(url: impl Into<String>) -> Result<Self, JwtInitError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| JwtInitError::HttpClient(e.to_string()))?;
        Ok(Self {
            client,
            url: url.into(),
        })
    }
}

#[cfg(feature = "jwt-jwks")]
#[async_trait]
impl JwksSource for HttpJwksSource {
    async fn fetch(&self) -> Result<JwkSet, String> {
        let response = self
            .client
            .get(&self.url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("JWKS endpoint returned HTTP {}", response.status()));
        }
        response.json::<JwkSet>().await.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};
    use serde_json::json;

    const ISSUER: &str = "http://test-issuer/realms/acme";
    const SECRET: &str = "unit-test-secret";

    fn authenticator(audience: Option<&str>) -> JwtAuthenticator {
        JwtAuthenticator::new(JwtConfig {
            issuer: Some(ISSUER.into()),
            audience: audience.map(str::to_owned),
            algorithms: vec!["HS256".into()],
            secret: Some(SecretString::from(SECRET.to_owned())),
            scope_claim: Some("scope".into()),
            ..JwtConfig::default()
        })
        .expect("test authenticator builds")
    }

    fn token(aud: Option<&str>) -> String {
        let exp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 300;
        let mut claims = json!({
            "iss": ISSUER,
            "sub": "u1",
            "exp": exp,
            "scope": "openid profile",
            "roles": ["acme-user"],
        });
        if let Some(aud) = aud {
            claims["aud"] = json!(aud);
        }
        encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(SECRET.as_bytes()).unwrap(),
        )
        .unwrap()
    }

    /// Keycloak always puts an `aud` claim on access tokens. With no expected
    /// audience configured the verifier must ignore it (Spring's default);
    /// jsonwebtoken's own default would reject the token as `InvalidAudience`.
    #[tokio::test]
    async fn token_with_aud_verifies_when_no_audience_is_configured() {
        let principal = authenticator(None)
            .authenticate_token(&token(Some("account")))
            .await
            .expect("aud is not validated when unconfigured");
        assert_eq!(principal.subject(), "u1");
        assert!(principal.has_role("acme-user"));
    }

    #[tokio::test]
    async fn configured_audience_is_enforced() {
        let auth = authenticator(Some("acme-api"));
        assert!(auth
            .authenticate_token(&token(Some("acme-api")))
            .await
            .is_ok());
        assert_eq!(
            auth.authenticate_token(&token(Some("account")))
                .await
                .unwrap_err(),
            AuthError::InvalidAudience
        );
    }
}
