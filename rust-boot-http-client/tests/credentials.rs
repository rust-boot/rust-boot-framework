//! Credential-path tests (LLD-07 §4): exchange mode, raw forwarding, the
//! master switch, fail-closed behavior, and the non-secret-leak shape.

use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::http::HeaderMap;
use axum::routing::any;
use axum::Json;
use rust_boot_core::context::{
    secret_string, AuthorizationPolicy, PropagationPolicy, RequestContext,
};
use rust_boot_core::SecretString;
use rust_boot_http_client::{BootHttpClient, TokenError, TokenExchanger};

async fn stub() -> (String, Arc<Mutex<HeaderMap>>) {
    let seen: Arc<Mutex<HeaderMap>> = Arc::new(Mutex::new(HeaderMap::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen2 = Arc::clone(&seen);
    tokio::spawn(async move {
        let app = axum::Router::new().fallback(any(move |req: Request| {
            let seen = Arc::clone(&seen2);
            async move {
                *seen.lock().unwrap() = req.headers().clone();
                Json(serde_json::json!({ "ok": true }))
            }
        }));
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), seen)
}

fn ctx_with_bearer(raw: &str) -> RequestContext {
    RequestContext::builder()
        .correlation_id("c")
        .authorization(secret_string(raw))
        .build()
}

/// Deterministic stand-in: `Bearer exchanged-for-{audience}`.
struct FakeExchanger {
    calls: Arc<Mutex<Vec<String>>>,
    reject: bool,
}

#[async_trait::async_trait]
impl TokenExchanger for FakeExchanger {
    async fn exchange(
        &self,
        incoming: &SecretString,
        audience: &str,
    ) -> Result<SecretString, TokenError> {
        // Record that the incoming secret reached the exchanger (it is the
        // one place the raw secret is legitimately exposed) without ever
        // storing or formatting it.
        let _ = incoming;
        self.calls.lock().unwrap().push(audience.to_owned());
        if self.reject {
            return Err(TokenError::Rejected {
                reason: "unknown audience".into(),
            });
        }
        Ok(secret_string(&format!("Bearer exchanged-for-{audience}")))
    }
}

fn auth_enabled(allowed_hosts: Vec<String>) -> PropagationPolicy {
    PropagationPolicy {
        authorization: AuthorizationPolicy {
            enabled: true,
            allowed_hosts,
        },
        ..Default::default()
    }
}

#[tokio::test]
async fn exchange_mode_sends_scoped_token_not_the_raw_bearer() {
    let (base, seen) = stub().await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let client = BootHttpClient::builder()
        .policy(auth_enabled(vec![])) // NOTE: empty allow-list — audience scoping replaces it
        .token_exchange(Arc::new(FakeExchanger {
            calls: Arc::clone(&calls),
            reject: false,
        }))
        .build();

    client
        .send_with(&ctx_with_bearer("Bearer raw-incoming"), client.get(&base))
        .await
        .unwrap();

    let headers = seen.lock().unwrap().clone();
    let auth = headers.get("authorization").unwrap().to_str().unwrap();
    assert_eq!(auth, "Bearer exchanged-for-127.0.0.1");
    assert!(!auth.contains("raw-incoming"), "raw secret must not ride");
    assert_eq!(*calls.lock().unwrap(), vec!["127.0.0.1".to_string()]);
}

#[tokio::test]
async fn exchange_still_requires_the_master_switch() {
    // An exchanger alone must not send credentials: authorization.enabled is
    // the off-by-default master (ADR-0012 defense in depth).
    let (base, seen) = stub().await;
    let client = BootHttpClient::builder()
        .token_exchange(Arc::new(FakeExchanger {
            calls: Arc::new(Mutex::new(Vec::new())),
            reject: false,
        }))
        .build(); // default policy: authorization disabled

    client
        .send_with(&ctx_with_bearer("Bearer raw"), client.get(&base))
        .await
        .unwrap();
    assert!(seen.lock().unwrap().get("authorization").is_none());
}

#[tokio::test]
async fn exchange_failure_is_fail_closed() {
    let (base, seen) = stub().await;
    let client = BootHttpClient::builder()
        .policy(auth_enabled(vec![]))
        .token_exchange(Arc::new(FakeExchanger {
            calls: Arc::new(Mutex::new(Vec::new())),
            reject: true,
        }))
        .build();

    let err = client
        .send_with(&ctx_with_bearer("Bearer raw"), client.get(&base))
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            rust_boot_http_client::ClientError::TokenExchange { .. }
        ),
        "{err:?}"
    );
    // The request never reached the server (fail-closed, not partial creds).
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn raw_forwarding_without_exchanger_unchanged() {
    // Regression pin for the step-1 path inside the new gate: enabled +
    // listed host + no exchanger ⇒ raw bearer.
    let (base, seen) = stub().await;
    let client = BootHttpClient::builder()
        .policy(auth_enabled(vec!["127.0.0.1".into()]))
        .build();
    client
        .send_with(&ctx_with_bearer("Bearer raw"), client.get(&base))
        .await
        .unwrap();
    assert_eq!(
        seen.lock().unwrap().get("authorization").unwrap(),
        "Bearer raw"
    );
}

#[tokio::test]
async fn ctx_without_credential_never_injects() {
    let (base, seen) = stub().await;
    let client = BootHttpClient::builder()
        .policy(auth_enabled(vec!["127.0.0.1".into()]))
        .build();
    let ctx = RequestContext::builder().correlation_id("no-auth").build();
    client.send_with(&ctx, client.get(&base)).await.unwrap();
    assert!(seen.lock().unwrap().get("authorization").is_none());
}
