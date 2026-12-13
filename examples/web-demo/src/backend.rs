//! The in-process "downstream service" `/propagate` calls.

use axum::extract::Request;
use axum::routing::any;
use axum::Json;

/// Plain axum (not rust-boot) on purpose: it is the *other* team's service from
/// this app's perspective — it reports which context headers actually arrived,
/// proving the client's policy end-to-end.
async fn whoami(req: Request) -> Json<serde_json::Value> {
    let h = req.headers();
    let get = |name: &str| {
        h.get(name)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.to_owned())
            .unwrap_or_else(|| "<absent>".into())
    };
    Json(serde_json::json!({
        "x-correlation-id": get("x-correlation-id"),
        "traceparent": get("traceparent"),
        "authorization": get("authorization"),
    }))
}

/// Binds on an ephemeral port and serves until process exit; returns the base
/// URL (`http://127.0.0.1:PORT`).
pub async fn spawn() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("backend bind");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, axum::Router::new().route("/whoami", any(whoami)))
            .await
            .expect("backend serve");
    });
    format!("http://{addr}")
}
