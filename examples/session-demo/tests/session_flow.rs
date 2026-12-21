//! End-to-end session-cookie + CSRF flow over the real layered router.
//!
//! No sockets: `rust-boot-test`'s `TestServer` drives the same axum stack the
//! binary serves, and the assertions walk the cookie lifecycle by hand
//! (login → use → CSRF reject → logout → reject).

use std::sync::Arc;

use rust_boot_test::{TestResponse, TestServer};
use serde_json::{json, Value};

async fn server() -> TestServer {
    session_demo::pin_registrations();
    let ctx = Arc::new(
        session_demo::builder_with(session_demo::test_config())
            .build()
            .expect("session-demo graph builds"),
    );
    let router = session_demo::app_router(Arc::clone(&ctx)).expect("session-demo router builds");
    TestServer::from_app(ctx, router)
}

/// One cookie's value from the response's `Set-Cookie` headers.
fn cookie(response: &TestResponse, name: &str) -> Option<String> {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with(&format!("{name}=")))
        .and_then(|value| value.split(';').next())
        .and_then(|pair| pair.split_once('='))
        .map(|(_, value)| value.to_owned())
}

/// Log in and return `(session id, csrf token)`.
async fn login(server: &TestServer, username: &str, password: &str) -> (String, String) {
    let response = server
        .post("/auth/login")
        .json(&json!({ "username": username, "password": password }))
        .send()
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    let session = cookie(&response, "RUST_BOOT_SESSION").expect("session cookie");
    let csrf_cookie = cookie(&response, "RUST_BOOT_CSRF").expect("csrf cookie");
    let body: Value = response.json();
    let csrf = body["csrfToken"].as_str().expect("csrfToken").to_owned();
    assert_eq!(csrf_cookie, csrf, "cookie and body carry the same token");
    (session, csrf)
}

#[tokio::test]
async fn browser_harness_is_served_at_root() {
    let server = server().await;
    let response = server.get("/").send().await;
    assert_eq!(response.status_code(), 200);
    assert!(
        response
            .content_type()
            .unwrap_or_default()
            .starts_with("text/html"),
        "expected HTML, got {:?}",
        response.content_type()
    );
    let page = response.text();
    assert!(page.contains("rust-boot session demo"));
    assert!(page.contains("/auth/login"));
    assert!(page.contains("x-csrf-token"));
}

#[tokio::test]
async fn login_session_csrf_and_logout() {
    let server = server().await;
    let (session, csrf) = login(&server, "alice", "password").await;

    // The session cookie authenticates, and the principal reaches the handler.
    let response = server
        .get("/auth/me")
        .cookie("RUST_BOOT_SESSION", &session)
        .send()
        .await;
    assert_eq!(response.status_code(), 200);
    assert_eq!(response.json_value()["subject"], "alice");
    assert_eq!(response.json_value()["roles"], json!(["user"]));

    // Authenticated but not an admin: 403, not 401.
    assert_eq!(
        server
            .get("/admin")
            .cookie("RUST_BOOT_SESSION", &session)
            .send()
            .await
            .status_code(),
        403
    );

    // Unsafe request without the CSRF echo header: 403.
    assert_eq!(
        server
            .post("/auth/logout")
            .cookie("RUST_BOOT_SESSION", &session)
            .send()
            .await
            .status_code(),
        403
    );

    // Wrong token: 403.
    assert_eq!(
        server
            .post("/auth/logout")
            .cookie("RUST_BOOT_SESSION", &session)
            .cookie("RUST_BOOT_CSRF", &csrf)
            .csrf("not-the-token")
            .send()
            .await
            .status_code(),
        403
    );

    // Correct token: the session is destroyed and both cookies are cleared.
    let response = server
        .post("/auth/logout")
        .cookie("RUST_BOOT_SESSION", &session)
        .cookie("RUST_BOOT_CSRF", &csrf)
        .csrf(&csrf)
        .send()
        .await;
    assert_eq!(response.status_code(), 204);
    let cleared = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter(|value| value.contains("Max-Age=0"))
        .count();
    assert_eq!(cleared, 2, "session + csrf cookies cleared");

    // The old id is gone from the store: 401.
    assert_eq!(
        server
            .get("/auth/me")
            .cookie("RUST_BOOT_SESSION", &session)
            .send()
            .await
            .status_code(),
        401
    );
}

#[tokio::test]
async fn admin_role_login_and_bad_credentials() {
    let server = server().await;

    assert_eq!(
        server
            .post("/auth/login")
            .json(&json!({ "username": "alice", "password": "wrong" }))
            .send()
            .await
            .status_code(),
        401
    );

    let (session, _csrf) = login(&server, "admin", "admin").await;
    let response = server
        .get("/admin")
        .cookie("RUST_BOOT_SESSION", &session)
        .send()
        .await;
    assert_eq!(response.status_code(), 200);
    assert_eq!(response.json_value()["scope"], "admin");
}

#[tokio::test]
async fn login_rotates_a_presented_session() {
    let server = server().await;
    let (first, _) = login(&server, "alice", "password").await;

    // Log in again while presenting the first id: it must be deleted, not reused.
    let response = server
        .post("/auth/login")
        .cookie("RUST_BOOT_SESSION", &first)
        .json(&json!({ "username": "alice", "password": "password" }))
        .send()
        .await;
    assert_eq!(response.status_code(), 200);
    let second = cookie(&response, "RUST_BOOT_SESSION").expect("new session cookie");
    assert_ne!(first, second);

    assert_eq!(
        server
            .get("/auth/me")
            .cookie("RUST_BOOT_SESSION", &first)
            .send()
            .await
            .status_code(),
        401
    );
    assert_eq!(
        server
            .get("/auth/me")
            .cookie("RUST_BOOT_SESSION", &second)
            .send()
            .await
            .status_code(),
        200
    );
}
