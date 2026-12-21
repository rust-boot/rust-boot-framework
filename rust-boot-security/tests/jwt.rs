//! Integration coverage for the JWT authenticator (ADR-0020).
//!
//! Fixtures are a throw-away RSA keypair committed under `tests/fixtures/`;
//! they sign nothing outside this test suite.

#![cfg(feature = "jwt")]

use std::sync::Arc;

use jsonwebtoken::jwk::{Jwk, JwkSet};
use jsonwebtoken::{encode, get_current_timestamp, Algorithm, EncodingKey, Header};
use rust_boot_core::{Config, SecretString};
use rust_boot_security::{
    AuthError, Authenticator, JwksSource, JwtAuthenticator, JwtConfig, JwtInitError,
};
use rust_boot_web::AppError;
use serde_json::{json, Value};

const PRIVATE_PEM: &str = include_str!("fixtures/rsa_private.pem");
const PUBLIC_PEM: &str = include_str!("fixtures/rsa_public.pem");
const HS_SECRET: &str = "test-secret-at-least-32-bytes-long!!";

fn claims() -> Value {
    json!({
        "sub": "user-1",
        "iss": "https://issuer.test",
        "aud": "acme-api",
        "exp": get_current_timestamp() + 300,
        "roles": ["ROLE_acme-user", "acme-admin"],
        "scope": "orders:read orders:write",
    })
}

fn hs_config() -> JwtConfig {
    JwtConfig {
        secret: Some(SecretString::from(HS_SECRET.to_owned())),
        algorithms: vec!["HS256".to_owned()],
        issuer: Some("https://issuer.test".to_owned()),
        audience: Some("acme-api".to_owned()),
        scope_claim: Some("scope".to_owned()),
        leeway_secs: 0,
        ..JwtConfig::default()
    }
}

fn hs_token(claims: &Value) -> String {
    encode(
        &Header::new(Algorithm::HS256),
        claims,
        &EncodingKey::from_secret(HS_SECRET.as_bytes()).expect("hmac key"),
    )
    .expect("sign hs256")
}

fn rsa_token(claims: &Value, kid: Option<&str>) -> String {
    let mut header = Header::new(Algorithm::RS256);
    header.kid = kid.map(ToOwned::to_owned);
    let key = EncodingKey::from_rsa_pem(PRIVATE_PEM.as_bytes()).expect("rsa private key");
    encode(&header, claims, &key).expect("sign rs256")
}

fn test_jwks(kids: &[&str]) -> JwkSet {
    let key = EncodingKey::from_rsa_pem(PRIVATE_PEM.as_bytes()).expect("rsa private key");
    let jwk = Jwk::from_encoding_key(&key, Algorithm::RS256).expect("jwk");
    JwkSet {
        keys: kids
            .iter()
            .map(|kid| {
                let mut jwk = jwk.clone();
                jwk.common.key_id = Some((*kid).to_owned());
                jwk
            })
            .collect(),
    }
}

/// A JWKS source that never touches the network — proves the cache/selection
/// logic without a server.
struct StaticJwks(JwkSet);

#[async_trait::async_trait]
impl JwksSource for StaticJwks {
    async fn fetch(&self) -> Result<JwkSet, String> {
        Ok(self.0.clone())
    }
}

fn config_from_yaml(yaml: &str) -> Config {
    Config::builder()
        .no_files()
        .no_process_env()
        .no_process_args()
        .yaml_str(yaml)
        .build()
        .expect("config builds")
}

fn indent(pem: &str, spaces: usize) -> String {
    let pad = " ".repeat(spaces);
    pem.lines()
        .map(|line| format!("{pad}{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn valid_hs256_token_yields_a_principal() {
    let auth = JwtAuthenticator::new(hs_config()).expect("authenticator");
    let principal = auth.authenticate_token(&hs_token(&claims())).await.unwrap();

    assert_eq!(principal.subject(), "user-1");
    // `ROLE_` is stripped at the boundary; roles/authorities stay separate.
    assert_eq!(
        principal
            .roles()
            .iter()
            .map(|r| r.as_str())
            .collect::<Vec<_>>(),
        ["acme-user", "acme-admin"]
    );
    assert!(principal.has_any_role(&["acme-admin"]));
    assert!(principal.has_any_role(&["ROLE_acme-user", "nope"]));
    assert!(!principal.has_any_role(&["data-admin"]));
    assert!(principal.has_authority("orders:write"));
}

#[tokio::test]
async fn principal_exposes_verified_claims_and_mirrors_sub() {
    let auth = JwtAuthenticator::new(hs_config()).expect("authenticator");
    let principal = auth.authenticate_token(&hs_token(&claims())).await.unwrap();

    let verified = principal.claims().expect("JWT principal carries claims");
    // `sub` is a typed field on the decoded claims, mirrored back into the map.
    assert_eq!(verified.get("sub").and_then(Value::as_str), Some("user-1"));
    assert_eq!(
        verified.get("scope").and_then(Value::as_str),
        Some("orders:read orders:write")
    );
    assert!(verified.contains("roles"));

    // Session/opaque authenticators leave claims empty: the type stays generic.
    let session_like = rust_boot_security::Principal::new("u1", [], []);
    assert!(session_like.claims().is_none());
}

#[tokio::test]
async fn claim_values_are_redacted_in_debug_by_default() {
    let mut token_claims = claims();
    token_claims["tenant"] = json!("secret-tenant");

    let auth = JwtAuthenticator::new(hs_config()).expect("authenticator");
    let principal = auth
        .authenticate_token(&hs_token(&token_claims))
        .await
        .unwrap();

    let debug = format!("{principal:?}");
    assert!(
        debug.contains("tenant"),
        "claim names stay visible: {debug}"
    );
    assert!(!debug.contains("secret-tenant"), "{debug}");
}

#[tokio::test]
async fn loggable_claims_are_shown_and_sensitive_claims_still_win() {
    let mut token_claims = claims();
    token_claims["tenant"] = json!("secret-tenant");
    token_claims["email"] = json!("dev@example.com");

    let config = JwtConfig {
        loggable_claims: vec!["tenant".to_owned(), "email".to_owned()],
        sensitive_claims: vec!["email".to_owned()],
        ..hs_config()
    };
    let auth = JwtAuthenticator::new(config).expect("authenticator");
    let principal = auth
        .authenticate_token(&hs_token(&token_claims))
        .await
        .unwrap();

    let debug = format!("{principal:?}");
    assert!(debug.contains("secret-tenant"), "{debug}");
    assert!(!debug.contains("dev@example.com"), "{debug}");
}

#[tokio::test]
async fn claim_logging_config_binds_from_yaml() {
    let yaml = "security:\n  jwt:\n    secret: only-for-dev-only\n    loggable-claims: [sub]\n    sensitive-claims: [email]\n";
    let config = config_from_yaml(yaml);
    let typed = JwtConfig::from_config(&config).expect("security.jwt binds");
    assert_eq!(typed.loggable_claims, ["sub"]);
    assert_eq!(typed.sensitive_claims, ["email"]);
}

#[tokio::test]
async fn authenticate_reads_the_authorization_header() {
    let auth = JwtAuthenticator::new(hs_config()).expect("authenticator");
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::AUTHORIZATION,
        format!("Bearer {}", hs_token(&claims())).parse().unwrap(),
    );

    let principal = auth.authenticate(&headers).await.unwrap();
    assert_eq!(principal.subject(), "user-1");

    let mut missing = http::HeaderMap::new();
    assert_eq!(
        auth.authenticate(&missing).await.unwrap_err(),
        AuthError::Missing
    );

    missing.insert(http::header::AUTHORIZATION, "Basic abc".parse().unwrap());
    assert_eq!(
        auth.authenticate(&missing).await.unwrap_err(),
        AuthError::UnsupportedScheme
    );
}

#[tokio::test]
async fn expired_token_is_rejected() {
    let auth = JwtAuthenticator::new(hs_config()).expect("authenticator");
    let mut claims = claims();
    claims["exp"] = json!(get_current_timestamp().saturating_sub(10));

    assert_eq!(
        auth.authenticate_token(&hs_token(&claims))
            .await
            .unwrap_err(),
        AuthError::Expired
    );
}

#[tokio::test]
async fn alg_none_is_rejected_before_verification() {
    use base64::Engine;

    let encode_segment = |value: &Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(value).expect("json"))
    };
    let token = format!(
        "{}.{}.",
        encode_segment(&json!({"alg": "none", "typ": "JWT"})),
        encode_segment(&claims())
    );

    let auth = JwtAuthenticator::new(hs_config()).expect("authenticator");
    assert_eq!(
        auth.authenticate_token(&token).await.unwrap_err(),
        AuthError::UnsupportedAlgorithm
    );
}

#[tokio::test]
async fn missing_claims_are_distinguished_from_empty_grants() {
    let auth = JwtAuthenticator::new(hs_config()).expect("authenticator");

    // Neither `roles` nor `scope`: the issuer did not provision this token.
    let mut absent = claims();
    absent.as_object_mut().unwrap().remove("roles");
    absent.as_object_mut().unwrap().remove("scope");
    assert_eq!(
        auth.authenticate_token(&hs_token(&absent))
            .await
            .unwrap_err(),
        AuthError::MissingRoles
    );

    // Present but empty: authentication succeeded, authorization will deny.
    let mut empty = claims();
    empty["roles"] = json!([]);
    empty["scope"] = json!("");
    let principal = auth.authenticate_token(&hs_token(&empty)).await.unwrap();
    assert!(principal.roles().is_empty());
    assert!(principal.authorities().is_empty());
    assert!(!principal.has_any_role(&["acme-user"]));

    // Required `sub` present in config but absent from the token.
    let mut no_sub = claims();
    no_sub.as_object_mut().unwrap().remove("sub");
    assert_eq!(
        auth.authenticate_token(&hs_token(&no_sub))
            .await
            .unwrap_err(),
        AuthError::MissingClaim("sub".to_owned())
    );
}

#[tokio::test]
async fn wrong_audience_and_issuer_are_rejected() {
    let auth = JwtAuthenticator::new(hs_config()).expect("authenticator");

    let mut bad_aud = claims();
    bad_aud["aud"] = json!("some-other-api");
    assert_eq!(
        auth.authenticate_token(&hs_token(&bad_aud))
            .await
            .unwrap_err(),
        AuthError::InvalidAudience
    );

    let mut bad_iss = claims();
    bad_iss["iss"] = json!("https://evil.test");
    assert_eq!(
        auth.authenticate_token(&hs_token(&bad_iss))
            .await
            .unwrap_err(),
        AuthError::InvalidIssuer
    );
}

#[tokio::test]
async fn roles_claim_name_is_configurable() {
    let config = JwtConfig {
        roles_claim: "entitlements".to_owned(),
        scope_claim: None,
        ..hs_config()
    };
    let auth = JwtAuthenticator::new(config).expect("authenticator");

    let mut claims = claims();
    claims.as_object_mut().unwrap().remove("roles");
    claims.as_object_mut().unwrap().remove("scope");
    claims["entitlements"] = json!("ROLE_acme-admin acme-user");

    let principal = auth.authenticate_token(&hs_token(&claims)).await.unwrap();
    assert!(principal.has_any_role(&["acme-admin"]));
    assert!(principal.has_role("acme-user"));
}

#[tokio::test]
async fn public_key_hardcoded_in_yaml_is_used() {
    let yaml = format!(
        "security:\n  jwt:\n    issuer: https://issuer.test\n    audience: acme-api\n    algorithms: [RS256]\n    public-key: |\n{}\n",
        indent(PUBLIC_PEM, 6)
    );
    let config = config_from_yaml(&yaml);
    let typed = JwtConfig::from_config(&config).expect("security.jwt binds");
    assert!(typed.jwks_url.is_none());
    assert!(typed.secret.is_none());
    assert!(typed
        .public_key
        .as_deref()
        .is_some_and(|pem| pem.contains("BEGIN PUBLIC KEY")));

    let auth = JwtAuthenticator::from_config(&config).expect("authenticator");
    let principal = auth
        .authenticate_token(&rsa_token(&claims(), None))
        .await
        .unwrap();
    assert_eq!(principal.subject(), "user-1");
}

#[tokio::test]
async fn key_source_is_exactly_one() {
    let missing = JwtConfig {
        secret: None,
        ..JwtConfig::default()
    };
    assert!(matches!(
        JwtAuthenticator::new(missing),
        Err(JwtInitError::NoKeySource)
    ));

    let ambiguous = JwtConfig {
        public_key: Some(PUBLIC_PEM.to_owned()),
        ..hs_config()
    };
    assert!(matches!(
        JwtAuthenticator::new(ambiguous),
        Err(JwtInitError::AmbiguousKeySource(_))
    ));

    let mismatched = JwtConfig {
        algorithms: vec!["RS256".to_owned()],
        ..hs_config()
    };
    assert!(matches!(
        JwtAuthenticator::new(mismatched),
        Err(JwtInitError::KeyAlgorithmMismatch("secret", _))
    ));
}

#[tokio::test]
async fn missing_section_is_a_startup_error() {
    let config = config_from_yaml("app:\n  greeting: hi\n");
    assert!(matches!(
        JwtConfig::from_config(&config),
        Err(JwtInitError::Config(_))
    ));
}

#[tokio::test]
async fn jwks_source_selects_by_kid() {
    let source = Arc::new(StaticJwks(test_jwks(&["k1", "k2"])));
    let config = JwtConfig {
        jwks_url: Some("https://idp.test/jwks.json".to_owned()),
        ..hs_config_no_secret()
    };
    let auth = JwtAuthenticator::with_jwks_source(config, source).expect("authenticator");

    let principal = auth
        .authenticate_token(&rsa_token(&claims(), Some("k1")))
        .await
        .unwrap();
    assert_eq!(principal.subject(), "user-1");

    assert_eq!(
        auth.authenticate_token(&rsa_token(&claims(), Some("rotated-away")))
            .await
            .unwrap_err(),
        AuthError::UnknownKeyId
    );

    // No `kid` + a multi-key set is ambiguous, not "try every key".
    assert_eq!(
        auth.authenticate_token(&rsa_token(&claims(), None))
            .await
            .unwrap_err(),
        AuthError::MissingKeyId
    );
}

fn hs_config_no_secret() -> JwtConfig {
    JwtConfig {
        secret: None,
        algorithms: vec!["RS256".to_owned()],
        issuer: Some("https://issuer.test".to_owned()),
        audience: Some("acme-api".to_owned()),
        scope_claim: Some("scope".to_owned()),
        leeway_secs: 0,
        ..JwtConfig::default()
    }
}

#[tokio::test]
async fn single_key_jwks_accepts_a_token_without_kid() {
    let source = Arc::new(StaticJwks(test_jwks(&["only-key"])));
    let config = JwtConfig {
        jwks_url: Some("https://idp.test/jwks.json".to_owned()),
        ..hs_config_no_secret()
    };
    let auth = JwtAuthenticator::with_jwks_source(config, source).expect("authenticator");

    let principal = auth
        .authenticate_token(&rsa_token(&claims(), None))
        .await
        .unwrap();
    assert!(principal.has_role("acme-user"));
}

#[tokio::test]
async fn errors_map_to_401_without_leaking_detail() {
    let app: AppError = AuthError::Expired.into();
    assert!(matches!(app, AppError::Unauthorized));
    let problem = app.to_problem_detail();
    assert_eq!(problem.status, 401);
}

#[tokio::test]
async fn principal_is_usable_as_a_trait_object() {
    let auth: Arc<dyn Authenticator> = Arc::new(JwtAuthenticator::new(hs_config()).unwrap());
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::AUTHORIZATION,
        format!("Bearer {}", hs_token(&claims())).parse().unwrap(),
    );
    let principal = auth.authenticate(&headers).await.unwrap();
    assert!(principal.has_any_role(&["acme-user", "acme-admin"]));
}
