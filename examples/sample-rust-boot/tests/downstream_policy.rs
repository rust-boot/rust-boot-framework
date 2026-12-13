//! Downstream calls go through the framework propagator, so the whole
//! `context.propagation` policy applies generically: correlation id, W3C
//! trace context, whitelisted attributes, and the bearer (only when the
//! authorization section enables it for the target host).

use std::sync::Arc;

use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use rust_boot_core::context::{secret_string, RequestContext};
use rust_boot_core::{with_context, PropagationPolicy};
use sample_rust_boot::config::{DownstreamConfig, JwtDownstreamConfig, MtlsDownstreamConfig};
use sample_rust_boot::downstream::Downstreams;
use serde_json::Value;

/// A stand-in downstream that echoes the context headers it received.
async fn spawn_echo() -> String {
    let app = Router::new().route(
        "/api/messages",
        get(|headers: HeaderMap| async move {
            let echo = |name: &str| {
                headers
                    .get(name)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned)
            };
            Json(serde_json::json!({
                "authorization": echo("authorization"),
                "x-correlation-id": echo("x-correlation-id"),
                "traceparent": echo("traceparent"),
                "x-tenant-id": echo("x-tenant-id"),
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

async fn downstreams(base_url: &str, propagation: PropagationPolicy) -> Downstreams {
    Downstreams::new(
        &DownstreamConfig {
            jwt: JwtDownstreamConfig {
                base_url: base_url.into(),
            },
            // Constructed but never called; the demo PKI is present in the
            // crate, so client construction is exercised too.
            mtls: MtlsDownstreamConfig::default(),
        },
        propagation,
    )
    .expect("downstream clients initialize")
}

/// The caller's request context: a correlation id, the (already validated)
/// bearer the inbound layer extracted, and an app attribute.
fn request_context() -> Arc<RequestContext> {
    Arc::new(
        RequestContext::builder()
            .correlation_id("demo-42")
            .authorization(secret_string("Bearer tok-123"))
            .attribute("x-tenant-id", "acme")
            .build(),
    )
}

fn policy(
    authorization: rust_boot_core::AuthorizationPolicy,
    headers: &[&str],
) -> PropagationPolicy {
    PropagationPolicy {
        authorization,
        headers: headers.iter().map(|h| (*h).to_owned()).collect(),
        ..PropagationPolicy::default()
    }
}

#[tokio::test]
async fn the_whole_context_propagates_generically() {
    let base = spawn_echo().await;
    let client = downstreams(
        &base,
        policy(
            rust_boot_core::AuthorizationPolicy {
                enabled: true,
                allowed_hosts: vec!["127.0.0.1".into()],
            },
            &["x-tenant-id"],
        ),
    )
    .await;

    let body: Value = with_context(request_context(), async {
        client.jwt_messages().await.unwrap()
    })
    .await;
    assert_eq!(body["authorization"], "Bearer tok-123");
    assert_eq!(body["x-correlation-id"], "demo-42");
    assert_eq!(body["x-tenant-id"], "acme");
}

#[tokio::test]
async fn bearer_is_dropped_for_a_host_not_in_the_allow_list_but_context_still_flows() {
    let base = spawn_echo().await;
    let client = downstreams(
        &base,
        policy(
            rust_boot_core::AuthorizationPolicy {
                enabled: true,
                allowed_hosts: vec!["downstream-jwt".into()],
            },
            &[],
        ),
    )
    .await;

    let body: Value = with_context(request_context(), async {
        client.jwt_messages().await.unwrap()
    })
    .await;
    assert_eq!(body["authorization"], Value::Null);
    assert_eq!(body["x-correlation-id"], "demo-42");
}

#[tokio::test]
async fn bearer_is_dropped_when_the_policy_is_disabled() {
    let base = spawn_echo().await;
    let client = downstreams(
        &base,
        policy(
            rust_boot_core::AuthorizationPolicy {
                enabled: false,
                allowed_hosts: vec!["127.0.0.1".into()],
            },
            &[],
        ),
    )
    .await;

    let body: Value = with_context(request_context(), async {
        client.jwt_messages().await.unwrap()
    })
    .await;
    assert_eq!(body["authorization"], Value::Null);
}

#[tokio::test]
async fn non_whitelisted_attributes_never_leave() {
    let base = spawn_echo().await;
    let client = downstreams(
        &base,
        policy(rust_boot_core::AuthorizationPolicy::default(), &[]),
    )
    .await;

    let body: Value = with_context(request_context(), async {
        client.jwt_messages().await.unwrap()
    })
    .await;
    assert_eq!(body["x-tenant-id"], Value::Null);
}

#[tokio::test]
async fn the_configured_application_policy_allows_the_demo_downstreams() {
    // application.yml: enabled with both compose service names + localhost.
    let config = sample_rust_boot::config();
    let context: rust_boot_core::ContextConfig = config.extract_prefix("context").unwrap();
    let authorization = context.propagation.authorization;
    assert!(authorization.enabled);
    for host in [
        "downstream-jwt",
        "downstream-mtls",
        "localhost",
        "127.0.0.1",
    ] {
        assert!(authorization.allows_host(host), "{host} not allow-listed");
    }
    assert!(!authorization.allows_host("evil.example.com"));
}
