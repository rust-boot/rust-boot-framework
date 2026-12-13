//! `Inject<T>` rejection path (ADR-0011 §Consequences): when a handler is wired
//! up **without** the DI hydration `Extension` — e.g. a controller assembled
//! manually, outside `#[controller]`'s generated router — the extractor surfaces
//! a thin 500 rather than a panic, and startup validation is the guard meant to
//! prevent this.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use rust_boot_web::{Inject, PROBLEM_JSON};
use tower::ServiceExt;

struct Widget {
    value: u32,
}

async fn needs_widget(svc: Inject<Widget>) -> Response {
    format!("value {}", svc.value).into_response()
}

#[tokio::test]
async fn unhydrated_injection_yields_500_problem_json() {
    // Router built by hand — deliberately WITHOUT the Extension<Arc<Widget>>
    // layer that #[controller] would normally inject.
    let app: Router<()> = Router::new().route("/w", get(needs_widget));

    let resp = app
        .oneshot(Request::builder().uri("/w").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(resp.status(), 500);
    assert_eq!(
        resp.headers()[axum::http::header::CONTENT_TYPE],
        PROBLEM_JSON,
        "500 must be application/problem+json"
    );

    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["status"], 500);
    assert_eq!(body["title"], "Internal Server Error");
    // 500 detail is sanitized — the internal type name must not leak.
    assert!(
        !body["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("Widget"),
        "internal type leaked to client body: {body}"
    );
}

#[tokio::test]
async fn hydrated_injection_serves_200() {
    let app: Router<()> = Router::new()
        .route("/w", get(needs_widget))
        .layer(axum::Extension(Arc::new(Widget { value: 7 })));

    let resp = app
        .oneshot(Request::builder().uri("/w").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"value 7");
}
