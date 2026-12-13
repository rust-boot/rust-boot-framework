//! Increment 13: the `ProblemLayer` end to end — every error shape a client can
//! get from a real `build_root_router` is `application/problem+json` (LLD-03 §5,
//! §9). The unit tests in `src/problem.rs` cover the function; these cover the
//! routing stack: axum's own rejections, the 405 it synthesizes, ordering against
//! `ContextLayer`, and that `AppError` responses are untouched.
//!
//! NB: this file deliberately does **not** use `rust-boot-test`. The harness
//! depends on rust-boot-web (its `web` feature), so a dev-dependency pointing
//! back would be a genuine dependency cycle — web's own tests use
//! `tower::ServiceExt::oneshot` directly for exactly that reason. The harness's
//! equivalent coverage lives in `rust-boot-test/tests/web_slice.rs`.

use std::sync::Arc;

use axum::extract::{Path, Query};
use axum::http::Method;
use axum::response::{IntoResponse, Response};
use axum::Json;
use rust_boot_core::{component, AppContext, Config};
use rust_boot_web::{build_root_router, controller, Inject, PROBLEM_JSON};
use tower::ServiceExt; // oneshot

#[derive(serde::Deserialize)]
struct Create {
    #[allow(dead_code)]
    name: String,
}

#[derive(serde::Deserialize)]
struct Filter {
    #[allow(dead_code)]
    limit: u32,
}

pub struct Widget;

#[component]
impl Widget {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Widget
    }
}

pub struct WidgetsController;

#[controller("/widgets")]
impl WidgetsController {
    /// Typed path param ⇒ axum's `PathRejection` (never an `AppError`).
    #[get("/{id}")]
    async fn show(_id: Path<u64>, _w: Inject<Widget>) -> Response {
        "widget".into_response()
    }

    /// Typed query ⇒ `QueryRejection`.
    #[get("/")]
    async fn list(_q: Query<Filter>, _w: Inject<Widget>) -> Response {
        "list".into_response()
    }

    /// Body parse ⇒ `JsonRejection`. `Json` must come last: it is the one
    /// extractor that consumes the request body (axum's ordering rule).
    #[post("/")]
    async fn create(_w: Inject<Widget>, _body: Json<Create>) -> Response {
        "created".into_response()
    }

    /// A handler that *chooses* a raw 5xx: normalization must still apply, and
    /// must not echo the body.
    #[delete("/{id}")]
    async fn remove(_id: Path<u64>, _w: Inject<Widget>) -> Response {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "driver said: password=hunter2",
        )
            .into_response()
    }

    /// Already-correct problem responses must survive byte-for-byte.
    #[patch("/{id}")]
    async fn patch_it(_id: Path<u64>, _w: Inject<Widget>) -> Response {
        rust_boot_web::AppError::Conflict {
            message: "nope".into(),
        }
        .into_response()
    }
}

fn app() -> axum::Router<()> {
    let ctx = Arc::new(
        AppContext::builder()
            .config(
                Config::builder()
                    .no_files()
                    .no_process_env()
                    .no_process_args()
                    .build()
                    .unwrap(),
            )
            .build()
            .expect("graph builds"),
    );
    build_root_router(ctx).expect("router builds")
}

struct Probe {
    status: u16,
    content_type: Option<String>,
    allow: Option<String>,
    echo: Option<String>,
    text: String,
}

impl Probe {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.text)
            .unwrap_or_else(|e| panic!("response is not JSON ({e}): {}", self.text))
    }
}

async fn probe(uri: &str, method: Method, headers: &[(&str, &str)], body: Vec<u8>) -> Probe {
    let mut builder = axum::http::Request::builder().method(method).uri(uri);
    {
        let slot = builder.headers_mut().expect("fresh builder");
        for (k, v) in headers {
            slot.append(
                axum::http::HeaderName::try_from(*k).expect("valid test header name"),
                axum::http::HeaderValue::try_from(*v).expect("valid test header value"),
            );
        }
    }
    let resp = app()
        .oneshot(
            builder
                .body(axum::body::Body::from(body))
                .expect("request builds"),
        )
        .await
        .expect("router is infallible");

    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let (status, content_type, allow, echo) = (
        resp.status().as_u16(),
        header(axum::http::header::CONTENT_TYPE.as_str()),
        header(axum::http::header::ALLOW.as_str()),
        header("x-correlation-id"),
    );
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body readable");
    Probe {
        status,
        content_type,
        allow,
        echo,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

/// The exact case increment 12 recorded as a gap: `400 text/plain`.
#[tokio::test]
async fn path_rejection_is_now_a_problem_document() {
    let p = probe("/widgets/abc", Method::GET, &[], vec![]).await;
    assert_eq!(p.status, 400);
    assert_eq!(p.content_type.as_deref(), Some(PROBLEM_JSON), "{}", p.text);
    let v = p.json();
    assert_eq!(v["status"], 400);
    assert_eq!(v["type"], rust_boot_web::REJECTED_KIND);
    assert_eq!(v["title"], "Bad Request");
    assert!(
        v["detail"].as_str().unwrap().contains("Cannot parse `abc`"),
        "the useful rejection text is preserved: {v}"
    );
}

#[tokio::test]
async fn query_and_json_rejections_normalize_too() {
    let q = probe("/widgets/?limit=many", Method::GET, &[], vec![]).await;
    assert_eq!(
        (q.status, q.content_type.as_deref()),
        (400, Some(PROBLEM_JSON))
    );
    assert_eq!(q.json()["type"], rust_boot_web::REJECTED_KIND);

    let j = probe(
        "/widgets/",
        Method::POST,
        &[("content-type", "application/json")],
        b"{ not json".to_vec(),
    )
    .await;
    assert_eq!(j.status, 400);
    assert_eq!(j.content_type.as_deref(), Some(PROBLEM_JSON));
    assert!(
        j.json()["detail"].as_str().unwrap().contains("JSON")
            || j.json()["detail"].as_str().unwrap().contains("parse"),
        "{}",
        j.text
    );
}

/// axum synthesizes 405 with an `allow` header and a bare body: status and
/// `allow` must survive, with no fabricated detail.
#[tokio::test]
async fn method_not_allowed_keeps_allow_and_gains_a_problem_body() {
    let p = probe("/widgets/1", Method::PUT, &[], vec![]).await;
    assert_eq!(p.status, 405);
    assert_eq!(p.content_type.as_deref(), Some(PROBLEM_JSON));
    let v = p.json();
    assert_eq!(v["status"], 405);
    assert_eq!(v["title"], "Method Not Allowed");
    assert!(v.get("detail").is_none(), "{v}");
    assert!(
        p.allow.as_deref().unwrap_or("<absent>").contains("GET"),
        "allow header survived: {:?}",
        p.allow
    );
}

/// A handler returning a raw 5xx leaks nothing — the rule `AppError::Internal`
/// already follows, now enforced stack-wide.
#[tokio::test]
async fn server_error_body_is_dropped_not_echoed() {
    let p = probe("/widgets/1", Method::DELETE, &[], vec![]).await;
    assert_eq!(p.status, 500);
    assert_eq!(p.content_type.as_deref(), Some(PROBLEM_JSON));
    assert!(
        !p.text.contains("hunter2") && !p.text.contains("driver"),
        "internal cause reached the client: {}",
        p.text
    );
    let v = p.json();
    assert_eq!(v["type"], rust_boot_web::INTERNAL_KIND);
    assert_eq!(v["status"], 500);
}

/// Idempotence: the layer must not re-wrap an existing problem document.
#[tokio::test]
async fn existing_problem_responses_are_untouched() {
    let p = probe("/widgets/1", Method::PATCH, &[], vec![]).await;
    assert_eq!(p.status, 409);
    assert_eq!(p.content_type.as_deref(), Some(PROBLEM_JSON));
    let v = p.json();
    assert_eq!(v["type"], "https://rust-boot.dev/errors/conflict");
    assert_eq!(v["detail"], "nope");
}

/// Layer ordering: `ContextLayer` sits outside `ProblemLayer`, so the correlation
/// echo lands on the *rewritten* response.
#[tokio::test]
async fn correlation_echo_survives_normalization() {
    let p = probe(
        "/widgets/abc",
        Method::GET,
        &[("x-correlation-id", "echo-me")],
        vec![],
    )
    .await;
    assert_eq!(p.status, 400);
    assert_eq!(p.content_type.as_deref(), Some(PROBLEM_JSON));
    assert_eq!(p.echo.as_deref(), Some("echo-me"), "{:?}", p.echo);
}

/// 404 (already problem+json via `not_found_fallback`) and 2xx pass-through.
#[tokio::test]
async fn fallback_and_success_paths_are_unchanged() {
    let nf = probe("/nothing-here", Method::GET, &[], vec![]).await;
    assert_eq!(nf.status, 404);
    assert_eq!(nf.content_type.as_deref(), Some(PROBLEM_JSON));
    assert_eq!(
        nf.json()["type"],
        "https://rust-boot.dev/errors/not-found",
        "still the AppError kind, not the rejection kind"
    );

    let ok = probe("/widgets/7", Method::GET, &[], vec![]).await;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.text, "widget");
    assert_ne!(
        ok.content_type.as_deref(),
        Some(PROBLEM_JSON),
        "success untouched"
    );
}
