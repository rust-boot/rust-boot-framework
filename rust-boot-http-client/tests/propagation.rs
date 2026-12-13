//! End-to-end propagation tests: `BootHttpClient` against a local axum stub
//! that echoes back what it received. (reqwest needs a real socket — no
//! `oneshot` here.) The stub binds `127.0.0.1:0`; tests read the assigned
//! port, so host-allow-list checks use `"127.0.0.1"`.

use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::http::HeaderMap;
use axum::routing::any;
use axum::Json;
use rust_boot_core::context::{
    secret_string, CorrelationPolicy, CorrelationSource, PropagationPolicy, RequestContext,
};
use rust_boot_http_client::BootHttpClient;

/// Spawn the echo stub capturing the last request's headers.
/// Returns (base_url, seen-headers-of-last-request).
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

fn ctx() -> RequestContext {
    RequestContext::builder()
        .correlation_id("corr-42")
        .trace("4bf92f3577b34da6a3ce929d0e0e4736", "00f067aa0ba902b7")
        .authorization(secret_string("Bearer incoming"))
        .attribute("x-tenant-id", "acme")
        .build()
}

#[tokio::test]
async fn default_policy_injects_correlation_and_trace_not_auth() {
    let (base, seen) = stub().await;
    let client = BootHttpClient::new();
    let resp = client.send_with(&ctx(), client.get(&base)).await.unwrap();
    assert!(resp.status().is_success());

    let headers = seen.lock().unwrap().clone();
    assert_eq!(headers.get("x-correlation-id").unwrap(), "corr-42");
    assert_eq!(
        headers.get("traceparent").unwrap(),
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
    );
    assert!(
        headers.get("authorization").is_none(),
        "secure by default: bearer must not forward"
    );
    assert!(
        headers.get("x-tenant-id").is_none(),
        "whitelist empty by default"
    );
}

#[tokio::test]
async fn allowlisted_host_receives_bearer_and_whitelist_attrs() {
    let (base, seen) = stub().await;
    let policy = PropagationPolicy {
        headers: vec!["x-tenant-id".into()],
        authorization: rust_boot_core::context::AuthorizationPolicy {
            enabled: true,
            allowed_hosts: vec!["127.0.0.1".into()],
        },
        ..Default::default()
    };
    let client = BootHttpClient::builder().policy(policy).build();
    client.send_with(&ctx(), client.get(&base)).await.unwrap();

    let headers = seen.lock().unwrap().clone();
    assert_eq!(headers.get("authorization").unwrap(), "Bearer incoming");
    assert_eq!(headers.get("x-tenant-id").unwrap(), "acme");
}

#[tokio::test]
async fn enabled_auth_without_listed_host_still_forwards_nothing() {
    // ADR-0012 defense-in-depth: enabled=true, but the allow-list is empty.
    let (base, seen) = stub().await;
    let policy = PropagationPolicy {
        authorization: rust_boot_core::context::AuthorizationPolicy {
            enabled: true,
            allowed_hosts: vec!["other.internal".into()],
        },
        ..Default::default()
    };
    let client = BootHttpClient::builder().policy(policy).build();
    client.send_with(&ctx(), client.get(&base)).await.unwrap();
    assert!(seen.lock().unwrap().get("authorization").is_none());
}

#[tokio::test]
async fn request_id_source_uses_configured_header() {
    let (base, seen) = stub().await;
    let policy = PropagationPolicy {
        correlation: CorrelationPolicy {
            source: CorrelationSource::RequestId,
            ..Default::default()
        },
        ..Default::default()
    };
    let client = BootHttpClient::builder().policy(policy).build();
    let ctx = RequestContext::builder().correlation_id("rid-99").build();
    client.send_with(&ctx, client.get(&base)).await.unwrap();

    let headers = seen.lock().unwrap().clone();
    assert_eq!(headers.get("x-request-id").unwrap(), "rid-99");
    assert!(headers.get("x-correlation-id").is_none());
}

#[tokio::test]
async fn no_ambient_context_sends_unmodified() {
    let (base, seen) = stub().await;
    let client = BootHttpClient::new();
    // send() with no current_context() set (this task has none).
    client.send(client.get(&base)).await.unwrap();
    let headers = seen.lock().unwrap().clone();
    assert!(headers.get("x-correlation-id").is_none());
    assert!(headers.get("traceparent").is_none());
}

#[tokio::test]
async fn ambient_context_flows_through_send() {
    let (base, seen) = stub().await;
    let client = BootHttpClient::new();
    let ctx = ctx();
    rust_boot_core::with_context(Arc::new(ctx), async {
        client.send(client.get(&base)).await.unwrap();
    })
    .await;
    assert_eq!(
        seen.lock().unwrap().get("x-correlation-id").unwrap(),
        "corr-42"
    );
}

#[tokio::test]
async fn status_is_not_an_error() {
    // S6: 4xx returns Ok(Response); the caller decides.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = axum::Router::new().fallback(any(|| async {
            (axum::http::StatusCode::NOT_FOUND, "nope")
        }));
        axum::serve(listener, app).await.unwrap();
    });
    let client = BootHttpClient::new();
    let resp = client
        .send_bare(client.get(format!("http://{addr}/x")))
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);
    // and error_for_status is the app's explicit call
    assert!(resp.error_for_status().is_err());
}

#[tokio::test]
async fn fluent_outbound_send_propagates() {
    // HLD-04 §6 fluency: client.get(url).send_with(ctx) — the Outbound
    // path, not the pass-through one.
    let (base, seen) = stub().await;
    let client = BootHttpClient::new();
    let resp = client.get(&base).send_with(&ctx()).await.unwrap();
    assert!(resp.status().is_success());
    let headers = seen.lock().unwrap().clone();
    assert_eq!(headers.get("x-correlation-id").unwrap(), "corr-42");
    assert!(headers.get("traceparent").is_some());
}

#[tokio::test]
async fn escape_hatch_builder_send_skips_propagation() {
    // The documented foot-gun: dropping to reqwest's own send bypasses the
    // pipeline. Pinning it so the escape hatch's semantics never drift.
    let (base, seen) = stub().await;
    let client = BootHttpClient::new();
    client.get(&base).into_builder().send().await.unwrap();
    let headers = seen.lock().unwrap().clone();
    assert!(headers.get("x-correlation-id").is_none());
    assert!(headers.get("traceparent").is_none());
}

#[tokio::test]
async fn connect_failure_maps_to_connect_variant() {
    // Nothing bound on this port.
    let client = BootHttpClient::new();
    let err = client
        .send_bare(client.get("http://127.0.0.1:1/"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, rust_boot_http_client::ClientError::Connect { .. }),
        "got {err:?}"
    );
}
