//! Keycloak-aware authentication.
//!
//! rust-boot's [`JwtAuthenticator`] verifies the signature against the JWKS
//! endpoint, `exp`, and `iss` — exactly what Spring's resource server does.
//! Its configured roles claim is a *top-level* claim, while Keycloak nests
//! realm roles under `realm_access.roles`. This adapter keeps the framework
//! verifier (no custom crypto) and maps that nested claim into a
//! [`Principal`], copying the verifier's claims through so nothing downstream
//! has to re-decode the token.

use std::sync::Arc;

use rust_boot_core::async_trait;
use rust_boot_security::jwt::{JwtAuthenticator, JwtConfig, JwtInitError};
use rust_boot_security::{AuthError, Authenticator, Bearer, Claims, Principal, Role};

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

    /// Authenticate a raw token (used by tests and non-HTTP callers).
    pub async fn authenticate_token(&self, token: &str) -> Result<Principal, AuthError> {
        let verified = self.verifier.authenticate_token(token).await?;
        let roles = roles_from_claims(verified.claims())?;
        Ok(Principal::new(
            verified.subject(),
            roles,
            verified.authorities().iter().cloned(),
        )
        .with_claims_opt(verified.claims().cloned()))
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
