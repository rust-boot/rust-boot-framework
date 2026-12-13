//! Timeout mapping + opt-in retry behavior against a deliberately slow
//! first attempt (increment 7 plan S5 e2e leg; predicate edges live in
//! the crate unit tests).

use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};
use std::time::Duration;

use axum::routing::any;
use axum::Json;
use rust_boot_http_client::{BootHttpClient, ClientError};

/// Serves 200 but sleeps `first_delay_ms` on the very first request seen.
async fn flaky_stub() -> (String, Arc<AtomicU32>) {
    let hits = Arc::new(AtomicU32::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits2 = Arc::clone(&hits);
    tokio::spawn(async move {
        let app = axum::Router::new().fallback(any(move || {
            let hits = Arc::clone(&hits2);
            async move {
                let n = hits.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
                Json(serde_json::json!({ "attempt": n + 1 }))
            }
        }));
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), hits)
}

fn flaky_client(retries: u32) -> BootHttpClient {
    BootHttpClient::builder()
        .timeout(Duration::from_millis(120))
        .max_retries(retries)
        .retry_base_delay(Duration::from_millis(5))
        .build()
}

#[tokio::test]
async fn timeout_surfaces_when_retries_off() {
    let (base, hits) = flaky_stub().await;
    let client = flaky_client(0);
    let err = client.send_bare(client.get(&base)).await.unwrap_err();
    assert!(matches!(err, ClientError::Timeout), "{err:?}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn idempotent_get_retries_timeout_and_succeeds() {
    let (base, hits) = flaky_stub().await;
    let client = flaky_client(2);
    let resp = client.send_bare(client.get(&base)).await.unwrap();
    assert!(resp.status().is_success());
    assert_eq!(hits.load(Ordering::SeqCst), 2, "one timeout, one success");
}

#[tokio::test]
async fn non_idempotent_post_is_never_retried() {
    let (base, hits) = flaky_stub().await;
    let client = flaky_client(3);
    let err = client
        .send_bare(client.post(&base).json(&serde_json::json!({"a": 1})))
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::Timeout), "{err:?}");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "POST must not re-send on a timeout"
    );
}
