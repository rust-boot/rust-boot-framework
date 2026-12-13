//! End-to-end `jwks-url` coverage: an in-process JWKS endpoint, config
//! binding from YAML, kid selection, and the cache's single-fetch behaviour.

#![cfg(feature = "jwt-jwks")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::routing::get;
use axum::{Json, Router};
use jsonwebtoken::jwk::{Jwk, JwkSet};
use jsonwebtoken::{encode, get_current_timestamp, Algorithm, EncodingKey, Header};
use rust_boot_core::Config;
use rust_boot_security::{AuthError, JwtAuthenticator};
use serde_json::json;

const PRIVATE_PEM: &str = include_str!("fixtures/rsa_private.pem");

fn claims() -> serde_json::Value {
    json!({
        "sub": "user-1",
        "iss": "https://issuer.test",
        "aud": "acme-api",
        "exp": get_current_timestamp() + 300,
        "roles": ["ROLE_acme-user", "acme-admin"],
        "scope": "orders:read",
    })
}

fn rsa_token(kid: &str) -> String {
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(kid.to_owned());
    let key = EncodingKey::from_rsa_pem(PRIVATE_PEM.as_bytes()).expect("rsa private key");
    encode(&header, &claims(), &key).expect("sign rs256")
}

fn jwks() -> JwkSet {
    let key = EncodingKey::from_rsa_pem(PRIVATE_PEM.as_bytes()).expect("rsa private key");
    let mut jwk = Jwk::from_encoding_key(&key, Algorithm::RS256).expect("jwk");
    jwk.common.key_id = Some("k1".to_owned());
    JwkSet { keys: vec![jwk] }
}

#[tokio::test]
async fn jwks_url_from_yaml_is_fetched_once_and_used() {
    let hits = Arc::new(AtomicUsize::new(0));
    let handler_hits = Arc::clone(&hits);
    let keys = jwks();
    let app = Router::new().route(
        "/jwks.json",
        get(move || {
            let hits = Arc::clone(&handler_hits);
            let keys = keys.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                Json(keys)
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve jwks");
    });

    let yaml = format!(
        "security:\n  jwt:\n    issuer: https://issuer.test\n    audience: acme-api\n    algorithms: [RS256]\n    scope-claim: scope\n    jwks-url: http://{addr}/jwks.json\n"
    );
    let config = Config::builder()
        .no_files()
        .no_process_env()
        .no_process_args()
        .yaml_str(&yaml)
        .build()
        .expect("config builds");

    let auth = JwtAuthenticator::from_config(&config).expect("authenticator from yaml");

    let first = auth.authenticate_token(&rsa_token("k1")).await.unwrap();
    assert_eq!(first.subject(), "user-1");
    assert!(first.has_any_role(&["acme-user", "acme-admin"]));

    // Second request reuses the cached set (TTL 3600 s, kid present).
    let second = auth.authenticate_token(&rsa_token("k1")).await.unwrap();
    assert_eq!(second.subject(), "user-1");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "JWKS fetched per request");

    // Unknown kid is a 401, and rate-limiting means no extra fetch.
    assert_eq!(
        auth.authenticate_token(&rsa_token("rotated-away"))
            .await
            .unwrap_err(),
        AuthError::UnknownKeyId
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    server.abort();
}
