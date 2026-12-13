//! End-to-end `#[controller]` codegen test (Increment 5, step 6).
//!
//! Registers one controller with a concrete `Inject<Greeter>` route and a
//! trait-object `Inject<dyn Repo + Send + Sync>` route (the ADR-0019 seam),
//! then drives the assembled router through `tower::ServiceExt::oneshot` — no
//! socket. Proves: route table build, DI hydration into `Extension`s, and
//! startup `validate_controllers`.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Request};
use axum::response::{IntoResponse, Response};
use rust_boot_core::{component, AppContext, Config};
use rust_boot_web::prelude::*;
use tower::ServiceExt;

pub struct Greeter {
    pub message: &'static str,
}

#[component]
impl Greeter {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Greeter { message: "hi" }
    }
}

// --- trait-object seam (ADR-0019) ---
pub trait Repo: Send + Sync {
    fn name(&self) -> &'static str;
}
pub struct SqlRepo;
impl Repo for SqlRepo {
    fn name(&self) -> &'static str {
        "sql"
    }
}

/// The controller type; `#[controller]` reads its inherent impl's route methods
/// and emits a `ControllerDescriptor` (the struct itself is user-declared).
pub struct OrderController;

#[controller("/orders")]
impl OrderController {
    #[get("/{id}")]
    async fn get(id: Path<u64>, svc: Inject<Greeter>) -> Response {
        format!("{} {}", svc.message, *id).into_response()
    }

    #[get("/repo")]
    async fn repo(svc: Inject<dyn Repo + Send + Sync>) -> Response {
        svc.name().into_response()
    }
}

fn isolated_config() -> Config {
    Config::builder()
        .no_process_env()
        .no_process_args()
        .build()
        .expect("config builds")
}

async fn body_string(resp: Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read body");
    String::from_utf8_lossy(&bytes).into_owned()
}

#[tokio::test]
async fn concrete_and_dyn_injections_serve() {
    // Greeter is a #[component] (built eagerly); the trait object is supplied
    // via the register_dyn escape hatch (a concrete #[component] would occupy a
    // different TypeId slot — ADR-0008/0019).
    let ctx = Arc::new(
        AppContext::builder()
            .config(isolated_config())
            .register_dyn::<dyn Repo + Send + Sync>(Arc::new(SqlRepo))
            .build()
            .expect("context builds"),
    );

    let router = build_root_router(Arc::clone(&ctx)).expect("router builds");

    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/orders/42")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(body_string(resp).await, "hi 42");

    let resp = router
        .oneshot(
            Request::builder()
                .uri("/orders/repo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(body_string(resp).await, "sql");
}

#[tokio::test]
async fn missing_route_falls_through_to_404_problem_json() {
    let ctx = Arc::new(
        AppContext::builder()
            .config(isolated_config())
            .register_dyn::<dyn Repo + Send + Sync>(Arc::new(SqlRepo))
            .build()
            .unwrap(),
    );
    let router = build_root_router(ctx).expect("router builds");
    let resp = router
        .oneshot(Request::builder().uri("/nope").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    assert_eq!(
        resp.headers()[axum::http::header::CONTENT_TYPE],
        rust_boot_web::PROBLEM_JSON
    );
}

#[tokio::test]
async fn context_layer_propagates_correlation_to_handler() {
    let ctx = Arc::new(
        AppContext::builder()
            .config(isolated_config())
            .register_dyn::<dyn Repo + Send + Sync>(Arc::new(SqlRepo))
            .build()
            .unwrap(),
    );
    let router = build_root_router(ctx).expect("router builds");
    let resp = router
        .oneshot(
            Request::builder()
                .uri("/orders/repo")
                .header("x-correlation-id", "corr-xyz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    // ContextLayer echoes the correlation id back on the response.
    assert_eq!(resp.headers()["x-correlation-id"], "corr-xyz");
}
