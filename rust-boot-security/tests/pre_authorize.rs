//! End-to-end coverage for `#[pre_authorize(…)]` on `#[controller]` routes.
//!
//! The guard is a per-route `route_layer` emitted by the `#[controller]` macro:
//! no principal → **401**, principal without the grant → **403**, matching
//! grant → the handler runs. Drives the assembled router through
//! `tower::ServiceExt::oneshot` (no socket), inserting the `Principal` into
//! request extensions the way `require_authenticated` would.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rust_boot_core::{AppContext, Config};
use rust_boot_security::{Principal, Role};
use rust_boot_web::{build_root_router, controller};
use tower::ServiceExt;

pub struct AcmeController;

#[controller("/acme")]
impl AcmeController {
    #[get("/orders")]
    #[pre_authorize("hasAnyRole('acme-user','acme-admin')")]
    async fn list() -> Response {
        "orders".into_response()
    }

    #[post("/profile")]
    #[pre_authorize("isAuthenticated()")]
    async fn create() -> Response {
        "created".into_response()
    }

    #[get("/singleton")]
    #[pre_authorize("hasRole('acme-admin')")]
    async fn admin_only() -> Response {
        "admin".into_response()
    }

    #[get("/scoped")]
    #[pre_authorize("hasAnyAuthority('orders:read')")]
    async fn scoped() -> Response {
        "scoped".into_response()
    }

    // A sibling without a guard proves the layer is per-route, not
    // controller-wide.
    #[get("/public")]
    async fn public() -> Response {
        "public".into_response()
    }
}

fn router() -> axum::Router {
    let config = Config::builder()
        .no_process_env()
        .no_process_args()
        .build()
        .expect("config builds");
    let ctx = Arc::new(
        AppContext::builder()
            .config(config)
            .build()
            .expect("context builds"),
    );
    build_root_router(ctx).expect("router builds")
}

fn principal(roles: &[&str], authorities: &[&str]) -> Principal {
    Principal::new(
        "user-1",
        roles.iter().map(|r| Role::parse(r).unwrap()),
        authorities.iter().map(|a| Role::parse(a).unwrap()),
    )
}

async fn status(method: &str, path: &str, principal: Option<Principal>) -> StatusCode {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .expect("request builds");
    if let Some(principal) = principal {
        request.extensions_mut().insert(principal);
    }
    router()
        .oneshot(request)
        .await
        .expect("router responds")
        .status()
}

#[tokio::test]
async fn any_role_guard_is_401_403_200() {
    assert_eq!(
        status("GET", "/acme/orders", None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status("GET", "/acme/orders", Some(principal(&["data-admin"], &[]))).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status("GET", "/acme/orders", Some(principal(&["acme-admin"], &[]))).await,
        StatusCode::OK
    );
    // The `ROLE_` prefix normalizes on both sides.
    assert_eq!(
        status(
            "GET",
            "/acme/orders",
            Some(principal(&["ROLE_acme-user"], &[]))
        )
        .await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn is_authenticated_requires_a_principal() {
    assert_eq!(
        status("POST", "/acme/profile", None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status("POST", "/acme/profile", Some(principal(&[], &[]))).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn single_role_and_authority_guards_work() {
    assert_eq!(
        status(
            "GET",
            "/acme/singleton",
            Some(principal(&["acme-user"], &[]))
        )
        .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(
            "GET",
            "/acme/singleton",
            Some(principal(&["acme-admin"], &[]))
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        status("GET", "/acme/scoped", Some(principal(&[], &[]))).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(
            "GET",
            "/acme/scoped",
            Some(principal(&[], &["orders:read"]))
        )
        .await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn guards_do_not_leak_to_siblings_or_unmatched_routes() {
    assert_eq!(status("GET", "/acme/public", None).await, StatusCode::OK);
    assert_eq!(
        status("GET", "/acme/does-not-exist", None).await,
        StatusCode::NOT_FOUND
    );
}
