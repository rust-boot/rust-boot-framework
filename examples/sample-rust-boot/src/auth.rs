//! Keycloak-aware authentication.
//!
//! rust-boot's [`JwtAuthenticator`] verifies the signature against the JWKS
//! endpoint, `exp`, and `iss` — exactly what Spring's resource server does.
//! Its configured roles claim is a *top-level* claim, while Keycloak nests
//! realm roles under `realm_access.roles`. This adapter keeps the framework
//! verifier (no custom crypto), binds the token to this service (`azp` and
//! `typ`), and maps that nested claim into a [`Principal`], copying the
//! verifier's claims through so nothing downstream has to re-decode the token.

use std::sync::Arc;

use rust_boot_core::async_trait;
use rust_boot_security::jwt::{JwtAuthenticator, JwtConfig, JwtInitError};
use rust_boot_security::{AuthError, Authenticator, Bearer, Claims, Principal, Role};

use crate::config::SecurityConfig;

pub struct KeycloakAuthenticator {
    verifier: JwtAuthenticator,
    authorized_party: String,
    token_type: String,
}

impl KeycloakAuthenticator {
    /// Build from the sample's `app.security.*` config (JWKS validation).
    pub fn new(config: &SecurityConfig) -> Result<Self, JwtInitError> {
        let jwt = JwtConfig {
            issuer: Some(config.issuer.clone()),
            jwks_url: Some(config.jwk_set_uri.clone()),
            // Roles are mapped from `realm_access.roles` below; disabling the
            // framework's flat roles claim still leaves the `scope` claim as
            // the "token carries grants" signal the verifier requires.
            roles_claim: String::new(),
            scope_claim: Some("scope".into()),
            required_claims: vec!["exp".into(), "sub".into()],
            ..JwtConfig::default()
        };
        Self::build(jwt, &config.authorized_party, &config.token_type)
    }

    /// Explicit [`JwtConfig`] entry point (tests use an HMAC secret). Token
    /// binding uses this sample's defaults (`acme-web` / `Bearer`).
    pub fn from_jwt_config(config: JwtConfig) -> Result<Self, JwtInitError> {
        let defaults = SecurityConfig::default();
        Self::build(config, &defaults.authorized_party, &defaults.token_type)
    }

    fn build(
        config: JwtConfig,
        authorized_party: &str,
        token_type: &str,
    ) -> Result<Self, JwtInitError> {
        Ok(Self {
            verifier: JwtAuthenticator::new(config)?,
            authorized_party: authorized_party.to_owned(),
            token_type: token_type.to_owned(),
        })
    }

    /// Authenticate a raw token (used by tests and non-HTTP callers).
    pub async fn authenticate_token(&self, token: &str) -> Result<Principal, AuthError> {
        let verified = self.verifier.authenticate_token(token).await?;
        self.ensure_token_binding(verified.claims())?;
        let roles = roles_from_claims(verified.claims())?;
        Ok(Principal::new(
            verified.subject(),
            roles,
            verified.authorities().iter().cloned(),
        )
        .with_claims_opt(verified.claims().cloned()))
    }

    /// Bind the verified token to this service. `azp` names the Keycloak
    /// client the token was issued to; `aud` is deliberately not checked
    /// because access tokens commonly carry `aud: account` regardless of the
    /// requesting client. `typ` separates access tokens (`Bearer`) from ID
    /// tokens (`ID`), which share the signing key and `azp`.
    fn ensure_token_binding(&self, claims: Option<&Claims>) -> Result<(), AuthError> {
        let claims = claims.ok_or(AuthError::InvalidClaims)?;
        let azp = claims.get("azp").and_then(serde_json::Value::as_str);
        if azp != Some(self.authorized_party.as_str()) {
            return Err(AuthError::InvalidAudience);
        }
        let typ = claims.get("typ").and_then(serde_json::Value::as_str);
        if typ != Some(self.token_type.as_str()) {
            return Err(AuthError::InvalidToken);
        }
        Ok(())
    }
}

#[async_trait]
impl Authenticator for KeycloakAuthenticator {
    async fn authenticate(&self, headers: &axum::http::HeaderMap) -> Result<Principal, AuthError> {
        let raw = headers
            .get(axum::http::header::AUTHORIZATION)
            .ok_or(AuthError::Missing)?
            .to_str()
            .map_err(|_| AuthError::Malformed)?;
        let bearer = Bearer::from_header_value(raw)?;
        self.authenticate_token(bearer.token()).await
    }
}

/// Map Keycloak's nested `realm_access.roles` from the *verified* claims.
fn roles_from_claims(claims: Option<&Claims>) -> Result<Vec<Role>, AuthError> {
    let Some(roles) = claims
        .and_then(|claims| claims.get("realm_access"))
        .and_then(|realm| realm.get("roles"))
    else {
        return Ok(Vec::new());
    };
    let mut parsed = Vec::new();
    match roles {
        serde_json::Value::Array(items) => {
            for item in items {
                let raw = item.as_str().ok_or(AuthError::InvalidClaims)?;
                parsed.push(Role::parse(raw).map_err(|_| AuthError::InvalidClaims)?);
            }
        }
        serde_json::Value::String(raw) => {
            for item in raw.split_whitespace() {
                parsed.push(Role::parse(item).map_err(|_| AuthError::InvalidClaims)?);
            }
        }
        serde_json::Value::Null => {}
        _ => return Err(AuthError::InvalidClaims),
    }
    Ok(parsed)
}

/// Coerce the concrete authenticator into the `Arc<dyn Authenticator>` state
/// the framework middleware expects.
#[must_use]
pub fn as_authenticator(auth: Arc<KeycloakAuthenticator>) -> Arc<dyn Authenticator> {
    auth
}
