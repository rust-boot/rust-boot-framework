//! End-to-end RS256 + JWKS check: the exact production path
//! (`KeycloakAuthenticator::new` → `JwtAuthenticator` → HTTP JWKS fetch →
//! RSA signature verification), with a local JWKS server instead of Keycloak.
//!
//! `tests/fixtures/` holds a throw-away RSA keypair and its JWKS document,
//! generated with openssl. They are test material only.

use axum::{routing::get, Router};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use sample_rust_boot::auth::KeycloakAuthenticator;
use sample_rust_boot::config::SecurityConfig;
use serde_json::json;

const ISSUER: &str = "http://localhost:8081/realms/acme";
const PRIVATE_KEY: &str = include_str!("fixtures/private.pem");
const JWKS: &str = include_str!("fixtures/jwks.json");

async fn spawn_jwks_server() -> String {
    let app = Router::new().route(
        "/realms/acme/protocol/openid-connect/certs",
        get(|| async { JWKS }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn token() -> String {
    let exp = chrono::Utc::now().timestamp() + 300;
    let claims = json!({
        "iss": ISSUER,
        "sub": "621f8db9-52c6-4c28-a7dd-401aac384821",
        "preferred_username": "admin",
        "email": "admin@example.com",
        "exp": exp,
        "iat": exp - 300,
        "aud": "account",
        "azp": "acme-web",
        "typ": "Bearer",
        "scope": "openid profile email",
        "realm_access": { "roles": ["acme-admin", "acme-user", "offline_access"] },
    });
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("test-key".into());
    encode(
        &header,
        &claims,
        &EncodingKey::from_rsa_pem(PRIVATE_KEY.as_bytes()).unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn rs256_token_is_verified_against_a_fetched_jwks() {
    let jwks_url = format!(
        "{}/realms/acme/protocol/openid-connect/certs",
        spawn_jwks_server().await
    );
    let authenticator = KeycloakAuthenticator::new(&SecurityConfig {
        issuer: ISSUER.into(),
        jwk_set_uri: jwks_url,
    })
    .expect("verifier builds");

    let principal = authenticator
        .authenticate_token(&token())
        .await
        .expect("RS256 token verifies through JWKS");
    assert_eq!(principal.subject(), "621f8db9-52c6-4c28-a7dd-401aac384821");
    assert!(principal.has_role("acme-admin"));
    assert!(principal.has_role("acme-user"));
    assert!(principal.has_role("offline_access"));

    // The verified claims travel with the principal (no second decode), and
    // `sub` is mirrored into the map.
    let claims = principal.claims().expect("principal carries claims");
    assert_eq!(
        claims.get("sub").and_then(|v| v.as_str()),
        Some("621f8db9-52c6-4c28-a7dd-401aac384821")
    );
    assert!(claims.get("realm_access").is_some());
}

#[tokio::test]
async fn a_tampered_rs256_token_is_rejected() {
    let jwks_url = format!(
        "{}/realms/acme/protocol/openid-connect/certs",
        spawn_jwks_server().await
    );
    let authenticator = KeycloakAuthenticator::new(&SecurityConfig {
        issuer: ISSUER.into(),
        jwk_set_uri: jwks_url,
    })
    .unwrap();

    let mut tampered = token();
    // Flip a payload character (the signature no longer matches).
    let tail = tampered.pop().unwrap();
    tampered.push(if tail == 'A' { 'B' } else { 'A' });
    assert!(authenticator.authenticate_token(&tampered).await.is_err());
}

#[tokio::test]
async fn an_expired_rs256_token_is_rejected() {
    let jwks_url = format!(
        "{}/realms/acme/protocol/openid-connect/certs",
        spawn_jwks_server().await
    );
    let authenticator = KeycloakAuthenticator::new(&SecurityConfig {
        issuer: ISSUER.into(),
        jwk_set_uri: jwks_url,
    })
    .unwrap();

    let claims = json!({
        "iss": ISSUER,
        "sub": "u1",
        "exp": chrono::Utc::now().timestamp() - 600,
        "scope": "openid",
    });
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("test-key".into());
    let expired = encode(
        &header,
        &claims,
        &EncodingKey::from_rsa_pem(PRIVATE_KEY.as_bytes()).unwrap(),
    )
    .unwrap();

    let err = authenticator
        .authenticate_token(&expired)
        .await
        .unwrap_err();
    assert_eq!(err, rust_boot_security::AuthError::Expired);
}
