//! Session cookie authentication + CSRF (ADR-0022).
//!
//! Covers the store contract, cookie rendering/parsing, the authenticator's
//! 401 paths, and the CSRF middleware decision table. No sockets.

#![cfg(feature = "session")]

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::Router;
use http::header::COOKIE;
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use rust_boot_security::middleware::require_csrf;
use rust_boot_security::{
    AuthError, Authenticator, CsrfConfig, CsrfGuard, InMemorySessionStore, Principal, Role,
    SameSite, Session, SessionAuthenticator, SessionConfig, SessionCookieConfig, SessionError,
    SessionManager, SessionStore,
};
use tower::ServiceExt;

fn principal() -> Principal {
    Principal::new(
        "alice",
        [Role::parse("acme-user").unwrap()],
        [Role::parse("orders:read").unwrap()],
    )
}

fn cookie_header(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let value = pairs
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ");
    headers.insert(COOKIE, HeaderValue::from_str(&value).unwrap());
    headers
}

#[tokio::test]
async fn in_memory_store_round_trips_and_touches() {
    let store = InMemorySessionStore::new();
    let now = SystemTime::now();
    let session = Session::new("id-1", principal(), now, Duration::from_secs(60));
    store.save(session).await.unwrap();

    let loaded = store.load("id-1").await.unwrap().expect("saved");
    assert_eq!(loaded.id(), "id-1");
    assert_eq!(loaded.principal().subject(), "alice");
    assert_eq!(loaded.last_seen_at(), now);

    let touched = store
        .touch("id-1", now + Duration::from_secs(5))
        .await
        .unwrap()
        .expect("not expired");
    assert_eq!(touched.last_seen_at(), now + Duration::from_secs(5));
    // Absolute expiry does not slide.
    assert_eq!(touched.expires_at(), now + Duration::from_secs(60));

    store.delete("id-1").await.unwrap();
    assert!(store.load("id-1").await.unwrap().is_none());
    assert!(store.is_empty());
}

#[tokio::test]
async fn touch_deletes_an_expired_session() {
    let store = InMemorySessionStore::new();
    let now = SystemTime::now();
    store
        .save(Session::new(
            "id-1",
            principal(),
            now - Duration::from_secs(120),
            Duration::from_secs(60),
        ))
        .await
        .unwrap();

    assert!(store.touch("id-1", now).await.unwrap().is_none());
    assert!(store.load("id-1").await.unwrap().is_none());
}

#[test]
fn session_debug_masks_the_id() {
    let session = Session::new(
        "super-secret-id",
        principal(),
        SystemTime::now(),
        Duration::from_secs(60),
    );
    let debug = format!("{session:?}");
    assert!(!debug.contains("super-secret-id"), "{debug}");
    assert!(debug.contains("****"), "{debug}");
    assert!(debug.contains("alice"), "{debug}");
}

#[test]
fn cookie_renders_hardened_attributes_and_parses_multiple_headers() {
    let cookies = SessionCookieConfig::default();
    let rendered = cookies.set_cookie("abc123", Duration::from_secs(1800));
    assert!(
        rendered.starts_with("RUST_BOOT_SESSION=abc123; Path=/"),
        "{rendered}"
    );
    assert!(rendered.contains("; Max-Age=1800"), "{rendered}");
    assert!(rendered.contains("; HttpOnly"), "{rendered}");
    assert!(rendered.contains("; Secure"), "{rendered}");
    assert!(rendered.contains("; SameSite=Lax"), "{rendered}");

    // Two Cookie headers: the parser must look at both.
    let mut headers = HeaderMap::new();
    headers.append(COOKIE, HeaderValue::from_static("theme=dark"));
    headers.append(COOKIE, HeaderValue::from_static("RUST_BOOT_SESSION=abc123"));
    assert_eq!(cookies.extract_id(&headers), Some("abc123"));
}

#[test]
fn clear_cookie_expires_immediately() {
    let rendered = SessionCookieConfig::default().clear_cookie();
    assert!(rendered.contains("Max-Age=0"), "{rendered}");
    assert!(rendered.contains("HttpOnly"), "{rendered}");
}

#[test]
fn validation_rejects_unsafe_config() {
    let bad_name = SessionConfig {
        cookie_name: "bad name".to_owned(),
        ..SessionConfig::default()
    };
    assert!(matches!(
        bad_name.validate(),
        Err(SessionError::InvalidConfig("cookie-name"))
    ));

    let zero_ttl = SessionConfig {
        ttl_secs: 0,
        ..SessionConfig::default()
    };
    assert!(matches!(
        zero_ttl.validate(),
        Err(SessionError::InvalidConfig("ttl-secs"))
    ));

    let none_without_secure = SessionConfig {
        same_site: SameSite::None,
        secure: false,
        ..SessionConfig::default()
    };
    assert!(matches!(
        none_without_secure.validate(),
        Err(SessionError::InvalidConfig(_))
    ));
}

#[tokio::test]
async fn authenticator_resolves_a_session_and_rejects_the_rest() {
    let store: Arc<dyn SessionStore> = Arc::new(InMemorySessionStore::new());
    let cookies = SessionCookieConfig::default();
    let manager = SessionManager::new(Arc::clone(&store), cookies.clone(), Duration::from_secs(60));
    let authenticator = SessionAuthenticator::new(Arc::clone(&store), cookies);

    let id = manager.create(principal()).await.expect("session created");
    let headers = cookie_header(&[("RUST_BOOT_SESSION", &id)]);
    let resolved = authenticator.authenticate(&headers).await.unwrap();
    assert_eq!(resolved.subject(), "alice");
    assert!(
        resolved.claims().is_none(),
        "session principals carry no claims"
    );

    // Missing cookie.
    assert!(matches!(
        authenticator.authenticate(&HeaderMap::new()).await,
        Err(AuthError::Missing)
    ));

    // Unknown id.
    let unknown = cookie_header(&[("RUST_BOOT_SESSION", "nope")]);
    assert!(matches!(
        authenticator.authenticate(&unknown).await,
        Err(AuthError::InvalidToken)
    ));

    // Expired id: the store deletes it on touch.
    store
        .save(Session::new(
            "expired",
            principal(),
            SystemTime::now() - Duration::from_secs(120),
            Duration::from_secs(60),
        ))
        .await
        .unwrap();
    let expired = cookie_header(&[("RUST_BOOT_SESSION", "expired")]);
    assert!(matches!(
        authenticator.authenticate(&expired).await,
        Err(AuthError::InvalidToken)
    ));
    assert!(store.load("expired").await.unwrap().is_none());
}

#[tokio::test]
async fn login_rotation_deletes_the_presented_id() {
    let store: Arc<dyn SessionStore> = Arc::new(InMemorySessionStore::new());
    let manager = SessionManager::new(
        Arc::clone(&store),
        SessionCookieConfig::default(),
        Duration::from_secs(60),
    );
    let old = manager.create(principal()).await.unwrap();
    let new = manager.rotate(Some(&old), principal()).await.unwrap();
    assert_ne!(old, new);
    assert!(store.load(&old).await.unwrap().is_none());
    assert!(store.load(&new).await.unwrap().is_some());

    manager.destroy(&new).await.unwrap();
    assert!(store.load(&new).await.unwrap().is_none());
}

fn csrf_router(guard: CsrfGuard) -> Router {
    Router::new()
        .route(
            "/submit",
            axum::routing::get(|| async { "ok" }).post(|| async { "ok" }),
        )
        .route_layer(axum::middleware::from_fn_with_state(guard, require_csrf))
}

fn guard() -> CsrfGuard {
    CsrfGuard::new(
        CsrfConfig {
            secure: false,
            ..CsrfConfig::default()
        },
        "RUST_BOOT_SESSION",
    )
}

async fn submit(
    guard: CsrfGuard,
    method: Method,
    pairs: &[(&str, &str)],
    header: Option<&str>,
) -> StatusCode {
    let mut request = Request::builder().method(method).uri("/submit");
    if !pairs.is_empty() {
        let cookie = pairs
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        request = request.header("cookie", cookie);
    }
    if let Some(token) = header {
        request = request.header("x-csrf-token", token);
    }
    csrf_router(guard)
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn csrf_decision_table() {
    let guard = guard();

    // Safe method: no token needed.
    assert_eq!(
        submit(guard.clone(), Method::GET, &[], None).await,
        StatusCode::OK
    );

    // Stateless request: no cookies, nothing to protect.
    assert_eq!(
        submit(guard.clone(), Method::POST, &[], None).await,
        StatusCode::OK
    );

    // Session cookie without a CSRF token: reject.
    assert_eq!(
        submit(
            guard.clone(),
            Method::POST,
            &[("RUST_BOOT_SESSION", "sid")],
            None
        )
        .await,
        StatusCode::FORBIDDEN
    );

    // CSRF cookie but no header: reject.
    assert_eq!(
        submit(
            guard.clone(),
            Method::POST,
            &[("RUST_BOOT_CSRF", "tok")],
            None
        )
        .await,
        StatusCode::FORBIDDEN
    );

    // Cookie and header differ: reject.
    assert_eq!(
        submit(
            guard.clone(),
            Method::POST,
            &[("RUST_BOOT_CSRF", "tok-a")],
            Some("tok-b")
        )
        .await,
        StatusCode::FORBIDDEN
    );

    // Equal cookie and header: pass.
    assert_eq!(
        submit(
            guard.clone(),
            Method::POST,
            &[("RUST_BOOT_CSRF", "tok")],
            Some("tok")
        )
        .await,
        StatusCode::OK
    );

    // A stateless credential header bypasses the check.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/submit")
        .header("cookie", "RUST_BOOT_SESSION=sid")
        .header("authorization", "Bearer t");
    let status = csrf_router(guard.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::OK);
}

#[test]
fn csrf_cookie_is_script_readable_and_hardened() {
    let guard = guard();
    let rendered = guard.cookie_header("tok", Duration::from_secs(60));
    assert!(rendered.contains("RUST_BOOT_CSRF=tok"), "{rendered}");
    assert!(
        !rendered.contains("HttpOnly"),
        "JS must read the token: {rendered}"
    );
    assert!(rendered.contains("SameSite=Lax"), "{rendered}");
    assert!(rendered.contains("Max-Age=60"), "{rendered}");
}
