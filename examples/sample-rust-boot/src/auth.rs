//! Keycloak-aware authentication.
//!
//! rust-boot's [`JwtAuthenticator`] verifies the signature against the JWKS
//! endpoint, `exp`, and `iss` — exactly what Spring's resource server does.
//! Its configured roles claim is a *top-level* claim, while Keycloak nests
//! realm roles under `realm_access.roles`. This adapter keeps the framework
//! verifier (no custom crypto) and maps that nested claim into a
//! [`Principal`], so the stock Keycloak realm export can be used unchanged.

use std::sync::Arc;

use base64::Engine as _;
use rust_boot_core::async_trait;
use rust_boot_security::jwt::{JwtAuthenticator, JwtConfig, JwtInitError};
use rust_boot_security::{AuthError, Authenticator, Bearer, Principal, Role};
use serde_json::Value;

use crate::config::SecurityConfig;

pub struct KeycloakAuthenticator {
    verifier: JwtAuthenticator,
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
        Self::from_jwt_config(jwt)
    }

    /// Explicit [`JwtConfig`] entry point (tests use an HMAC secret).
    pub fn from_jwt_config(config: JwtConfig) -> Result<Self, JwtInitError> {
        Ok(Self {
            verifier: JwtAuthenticator::new(config)?,
        })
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

        // Signature/issuer/expiry are the framework verifier's decision.
        let verified = self.verifier.authenticate_token(bearer.token()).await?;
        let claims = decode_claims(bearer.token())?;

        Ok(Principal::new(
            verified.subject(),
            roles_from_claims(&claims)?,
            verified.authorities().iter().cloned(),
        ))
    }
}

impl KeycloakAuthenticator {
    /// Authenticate a raw token (used by tests and non-HTTP callers).
    pub async fn authenticate_token(&self, token: &str) -> Result<Principal, AuthError> {
        let verified = self.verifier.authenticate_token(token).await?;
        let claims = decode_claims(token)?;
        Ok(Principal::new(
            verified.subject(),
            roles_from_claims(&claims)?,
            verified.authorities().iter().cloned(),
        ))
    }
}

/// Decode the JWT payload **after** the verifier accepted the token. This is
/// not a second trust decision: it only reads claims for display and for the
/// Keycloak role mapping.
pub fn decode_claims(token: &str) -> Result<Value, AuthError> {
    let payload = token.split('.').nth(1).ok_or(AuthError::InvalidToken)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|_| AuthError::InvalidToken)?;
    serde_json::from_slice(&bytes).map_err(|_| AuthError::InvalidClaims)
}

fn roles_from_claims(claims: &Value) -> Result<Vec<Role>, AuthError> {
    let Some(roles) = claims.pointer("/realm_access/roles") else {
        return Ok(Vec::new());
    };
    let mut parsed = Vec::new();
    match roles {
        Value::Array(items) => {
            for item in items {
                let raw = item.as_str().ok_or(AuthError::InvalidClaims)?;
                parsed.push(Role::parse(raw).map_err(|_| AuthError::InvalidClaims)?);
            }
        }
        Value::String(raw) => {
            for item in raw.split_whitespace() {
                parsed.push(Role::parse(item).map_err(|_| AuthError::InvalidClaims)?);
            }
        }
        Value::Null => {}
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
