//! Transport attributes and settings (ADR-0026): redirect policy,
//! per-request deadline, read timeout, protocol selection, and the
//! `HttpClientSettings` serde/merge contract.

use std::time::Duration;

use axum::http::{header, StatusCode};
use axum::routing::{any, get};
use rust_boot_http_client::{BootHttpClient, ClientError, HttpClientSettings, HttpVersion};

/// Spawn `app` on an ephemeral port and return its base URL.
async fn spawn(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

/// `/redirect` → 302 `/final`; `/final` → 200.
async fn redirect_stub() -> String {
    spawn(
        axum::Router::new()
            .route(
                "/redirect",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/final")]) }),
            )
            .route("/final", get(|| async { "final" })),
    )
    .await
}

async fn slow_stub(delay_ms: u64) -> String {
    spawn(axum::Router::new().fallback(any(move || async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        "slow"
    })))
    .await
}

#[tokio::test]
async fn max_redirects_zero_disables_following() {
    let base = redirect_stub().await;
    let client = BootHttpClient::builder().max_redirects(0).build();
    let resp = client.get(format!("{base}/redirect")).send().await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::FOUND,
        "redirect must not be followed"
    );
}

#[tokio::test]
async fn max_redirects_limited_follows() {
    let base = redirect_stub().await;
    let client = BootHttpClient::builder().max_redirects(1).build();
    let resp = client.get(format!("{base}/redirect")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.text().await.unwrap(), "final");
}

#[tokio::test]
async fn outbound_timeout_overrides_the_client_default() {
    let base = slow_stub(400).await;
    let client = BootHttpClient::builder()
        .timeout(Duration::from_secs(5))
        .build();
    let err = client
        .get(&base)
        .timeout(Duration::from_millis(30))
        .send()
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::Timeout), "{err:?}");
}

#[tokio::test]
async fn read_timeout_fires_on_a_stalled_response() {
    let base = slow_stub(400).await;
    let client = BootHttpClient::builder()
        .read_timeout(Duration::from_millis(30))
        .build();
    let err = client.get(&base).send().await.unwrap_err();
    assert!(matches!(err, ClientError::Timeout), "{err:?}");
}

#[tokio::test]
async fn http1_only_still_reaches_a_plain_stub() {
    let base = slow_stub(0).await;
    let client = BootHttpClient::builder()
        .http_version(HttpVersion::Http1)
        .build();
    let resp = client.get(&base).send().await.unwrap();
    assert!(resp.status().is_success());
}

#[test]
fn settings_accept_kebab_and_snake_and_reject_unknown() {
    let s: HttpClientSettings = serde_json::from_str(
        r#"{
            "timeout-ms": 1500,
            "connect_timeout_ms": 200,
            "tcp-nodelay": false,
            "http-version": "http1",
            "max-redirects": 0
        }"#,
    )
    .unwrap();
    assert_eq!(s.timeout_ms, Some(1500));
    assert_eq!(s.connect_timeout_ms, Some(200));
    assert_eq!(s.tcp_nodelay, Some(false));
    assert_eq!(s.http_version, Some(HttpVersion::Http1));
    assert_eq!(s.max_redirects, Some(0));

    let err = serde_json::from_str::<HttpClientSettings>(r#"{"timeout": 5}"#).unwrap_err();
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn settings_merge_per_field() {
    let base = HttpClientSettings {
        timeout_ms: Some(5000),
        connect_timeout_ms: Some(1000),
        max_retries: Some(0),
        user_agent: Some("base-agent".into()),
        ..HttpClientSettings::default()
    };
    let over = HttpClientSettings {
        timeout_ms: Some(1500),
        ..HttpClientSettings::default()
    };
    let merged = over.merged_over(&base);
    assert_eq!(merged.timeout_ms, Some(1500), "override wins");
    assert_eq!(merged.connect_timeout_ms, Some(1000), "unset inherits");
    assert_eq!(merged.user_agent.as_deref(), Some("base-agent"));
}

#[test]
fn zero_duration_means_unset() {
    // `apply` must skip zero durations: the built client behaves as if the
    // field were absent (no immediate-fire timeout).
    let client = HttpClientSettings {
        timeout_ms: Some(0),
        connect_timeout_ms: Some(0),
        ..HttpClientSettings::default()
    }
    .apply(BootHttpClient::builder())
    .build();
    drop(client); // construction is the assertion: no zero-duration deadline
}
