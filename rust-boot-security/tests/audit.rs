//! Audit-event wiring: the HTTP middleware and session lifecycle emit the
//! structured events operators rely on, with context ids and no secrets.

use std::future::Future;
use std::sync::{Arc, Mutex};

use axum::routing::get;
use axum::{middleware, Router};
use rust_boot_security::middleware::require_authenticated;
use rust_boot_security::{AuthError, Authenticator, Principal};
use tower::ServiceExt;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry::Registry;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<(String, String)>>>);

impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        self.0
            .lock()
            .unwrap()
            .push((event.metadata().target().to_owned(), fields.0));
    }
}

#[derive(Default)]
struct Fields(String);

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.push_str(&format!("{}={} ", field.name(), value));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={:?} ", field.name(), value));
    }
}

/// Run `f` under a capturing subscriber and return its output plus the
/// captured `(target, fields)` pairs.
///
/// `set_default` installs a thread-local dispatcher; the tokio test runtime is
/// single-threaded, so holding the guard across awaits captures everything.
async fn captured<F: Future>(f: F) -> (F::Output, Vec<(String, String)>) {
    let capture = Capture::default();
    let subscriber = Registry::default().with(capture.clone());
    let guard = tracing::subscriber::set_default(subscriber);
    let out = f.await;
    drop(guard);
    let events = capture.0.lock().unwrap().clone();
    (out, events)
}

fn audit_events(events: &[(String, String)]) -> Vec<&str> {
    events
        .iter()
        .filter(|(target, _)| target == rust_boot_security::AUDIT_TARGET)
        .map(|(_, fields)| fields.as_str())
        .collect()
}

struct Failing;

#[async_trait::async_trait]
impl Authenticator for Failing {
    async fn authenticate(&self, _headers: &http::HeaderMap) -> Result<Principal, AuthError> {
        Err(AuthError::Expired)
    }
}

async fn ok() -> &'static str {
    "ok"
}

#[tokio::test]
async fn authentication_failure_is_audited_without_credentials() {
    let authenticator: Arc<dyn Authenticator> = Arc::new(Failing);
    let app = Router::new()
        .route("/private", get(ok))
        .route_layer(middleware::from_fn_with_state(
            authenticator,
            require_authenticated,
        ));

    let (response, events) = captured(async {
        app.oneshot(
            http::Request::builder()
                .uri("/private")
                .header("authorization", "Bearer super-secret-token")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
    })
    .await;

    assert_eq!(response.status(), http::StatusCode::UNAUTHORIZED);
    let audited = audit_events(&events);
    assert_eq!(audited.len(), 1, "{audited:?}");
    assert!(
        audited[0].contains("event=authentication-failed"),
        "{audited:?}"
    );
    assert!(audited[0].contains("reason=expired"), "{audited:?}");
    assert!(
        !audited[0].contains("super-secret-token"),
        "credential leaked into audit fields: {audited:?}"
    );
}

#[cfg(feature = "session")]
#[tokio::test]
async fn session_lifecycle_is_audited() {
    use std::time::Duration;

    use rust_boot_security::{InMemorySessionStore, Role, SessionCookieConfig, SessionManager};

    let store = Arc::new(InMemorySessionStore::new());
    let manager = SessionManager::new(
        store,
        SessionCookieConfig::default(),
        Duration::from_secs(60),
    );
    let principal = Principal::new(
        "alice",
        [Role::parse("acme-user").unwrap()],
        [] as [Role; 0],
    );

    let (_, events) = captured(async {
        let id = manager.create(principal.clone()).await.unwrap();
        manager.rotate(Some(&id), principal).await.unwrap();
        manager.destroy(&id).await.unwrap();
    })
    .await;

    let audited = audit_events(&events);
    assert_eq!(audited.len(), 3, "{audited:?}");
    assert!(audited[0].contains("event=session-created"), "{audited:?}");
    assert!(audited[1].contains("event=session-rotated"), "{audited:?}");
    assert!(
        audited[2].contains("event=session-destroyed"),
        "{audited:?}"
    );
    assert!(audited[0].contains("subject=alice"), "{audited:?}");
    assert!(audited[1].contains("subject=alice"), "{audited:?}");
}
