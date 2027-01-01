//! Opt-in Kafka round-trip for the sample's analytics publisher and consumer.
//!
//! Run with a Kafka broker on `localhost:9092` (for example
//! `docker compose up -d kafka` from this directory):
//!
//! ```sh
//! RUST_BOOT_MESSAGING_IT=1 cargo test -p sample-rust-boot \
//!   --test analytics_kafka -- --nocapture
//! ```
#![cfg(not(target_arch = "wasm32"))]

use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::Router;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use rust_boot_messaging::{
    KafkaTransport, MessageEnvelope, MessageError, MessageHandler, MessageTransport,
};
use rust_boot_security::jwt::JwtConfig;
use rust_boot_test::TestServer;
use sample_rust_boot::analytics::{start_consumer, AnalyticsPublisher};
use sample_rust_boot::auth::KeycloakAuthenticator;
use sample_rust_boot::config::AnalyticsConfig;
use serde_json::{json, Value};

const SECRET: &[u8] = b"sample-rust-boot-test-secret";
const ISSUER: &str = "http://test-issuer/realms/acme";

fn token(roles: &[&str], username: &str) -> String {
    let exp = chrono::Utc::now().timestamp() + 300;
    let claims = json!({
        "sub": format!("user-{username}"),
        "preferred_username": username,
        "iss": ISSUER,
        "exp": exp,
        "azp": "acme-web",
        "typ": "Bearer",
        "scope": "openid profile",
        "realm_access": { "roles": roles },
    });
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(SECRET).expect("test key"),
    )
    .expect("test token encodes")
}

fn authenticator() -> Arc<KeycloakAuthenticator> {
    let config = JwtConfig {
        issuer: Some(ISSUER.into()),
        algorithms: vec!["HS256".into()],
        secret: Some(rust_boot_core::SecretString::from(
            String::from_utf8(SECRET.to_vec()).unwrap(),
        )),
        roles_claim: String::new(),
        scope_claim: Some("scope".into()),
        required_claims: vec!["exp".into(), "sub".into()],
        ..JwtConfig::default()
    };
    Arc::new(KeycloakAuthenticator::from_jwt_config(config).expect("HMAC authenticator builds"))
}

async fn spawn_downstream(label: &'static str) -> String {
    let app = Router::new().route(
        "/api/messages",
        get(move || async move { axum::Json(json!({ "service": label, "ok": true })) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn wait_for_events(
    seen: &Arc<tokio::sync::Mutex<Vec<MessageEnvelope>>>,
    expected: usize,
) -> Vec<MessageEnvelope> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let current = seen.lock().await.clone();
        if current.len() >= expected {
            return current;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "timed out waiting for {expected} Kafka event(s); got {}",
                current.len()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn skip_unless_enabled() -> bool {
    if std::env::var("RUST_BOOT_MESSAGING_IT").as_deref() != Ok("1") {
        eprintln!(
            "skipping sample Kafka analytics test: set RUST_BOOT_MESSAGING_IT=1 (and run `docker compose up -d kafka`)"
        );
        return true;
    }
    false
}

fn unique(prefix: &str) -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis();
    format!("{prefix}-{}-{millis}", std::process::id())
}

struct RecordingHandler {
    seen: Arc<tokio::sync::Mutex<Vec<MessageEnvelope>>>,
}

#[rust_boot_core::async_trait]
impl MessageHandler for RecordingHandler {
    async fn handle(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
        self.seen.lock().await.push(message.clone());
        Ok(())
    }
}

fn sample_config(topic: &str, group: &str) -> rust_boot_core::Config {
    let overlay = format!(
        r#"
[app.analytics]
enabled = true
topic = "{topic}"

[messaging.kafka]
brokers = ["localhost:9092"]
group-id = "{group}"
auto-offset-reset = "earliest"
"#
    );
    sample_rust_boot::config_overlaying(&overlay)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publisher_sends_and_in_app_consumer_receives_the_event() {
    if skip_unless_enabled() {
        return;
    }

    let _obs = rust_boot_observability::init(&rust_boot_observability::ObservabilityConfig {
        service_name: "sample-rust-boot-analytics-it".to_string(),
        log_filter: "info".to_string(),
        ..Default::default()
    })
    .expect("tracing subscriber installs");

    let topic = unique("downstream-call-events");
    let group = unique("sample-rust-boot-analytics");
    let observer_group = format!("{group}-observer");
    let config = sample_config(&topic, &group);
    let observer_config = sample_config(&topic, &observer_group);

    let observer = KafkaTransport::from_config(&observer_config)
        .await
        .expect("observer Kafka transport");
    let seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let observer_subscription = observer
        .consume(
            &topic,
            Arc::new(RecordingHandler {
                seen: Arc::clone(&seen),
            }),
        )
        .await
        .expect("observer consume");

    let subscription = start_consumer(&config)
        .await
        .expect("in-app analytics consumer starts")
        .expect("analytics enabled");

    let analytics: AnalyticsConfig = config
        .extract_prefix("app.analytics")
        .expect("app.analytics binds");
    let publisher = AnalyticsPublisher::new(config.clone(), &analytics);
    publisher
        .publish("user-demo", "http://downstream-jwt:8081/api/messages")
        .await
        .expect("publish analytics event");

    let mut received = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while received.is_empty() {
        received = seen.lock().await.clone();
        if received.is_empty() && tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for Kafka event");
        }
        if received.is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    let envelope = &received[0];
    assert_eq!(envelope.topic(), topic);
    assert_eq!(envelope.key(), Some(&b"user-demo"[..]));
    let event: sample_rust_boot::analytics::DownstreamAnalyticsEvent =
        envelope.payload_json().expect("event JSON");
    assert_eq!(event.user_id, "user-demo");
    assert_eq!(
        event.downstream_url,
        "http://downstream-jwt:8081/api/messages"
    );

    // Give the in-app consumer a moment to log "analytic event received".
    tokio::time::sleep(Duration::from_secs(1)).await;

    // ---- end-to-end through the sample HTTP endpoints ----------------------
    let downstream_jwt = spawn_downstream("downstream-jwt").await;
    let downstream_mtls = spawn_downstream("downstream-mtls").await;
    let api_topic = unique("downstream-call-events-api");
    let api_group = unique("sample-rust-boot-analytics-api");
    let api_observer_group = format!("{api_group}-observer");
    let api_overlay = format!(
        r#"
[app.database]
url = "sqlite::memory:"
[data]
migrate_on_start = true
[app.analytics]
enabled = true
topic = "{api_topic}"
[messaging.kafka]
brokers = ["localhost:9092"]
group-id = "{api_group}"
auto-offset-reset = "earliest"
[http-client.clients."downstream-jwt"]
base-url = "{downstream_jwt}"
[http-client.clients."downstream-mtls"]
base-url = "{downstream_mtls}"
"#
    );
    let api_config = sample_rust_boot::config_overlaying(&api_overlay);
    let observer_overlay = api_overlay.replace(&api_group, &api_observer_group);
    let api_observer_config = sample_rust_boot::config_overlaying(&observer_overlay);

    let api_observer = KafkaTransport::from_config(&api_observer_config)
        .await
        .expect("API observer Kafka transport");
    let api_seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let api_observer_subscription = api_observer
        .consume(
            &api_topic,
            Arc::new(RecordingHandler {
                seen: Arc::clone(&api_seen),
            }),
        )
        .await
        .expect("API observer consume");

    let ctx =
        sample_rust_boot::started_context_with(api_config.clone(), Some(authenticator())).await;
    sample_rust_boot::seed(&ctx).await.expect("seed demo rows");
    let api_subscription = start_consumer(ctx.config())
        .await
        .expect("API in-app analytics consumer starts")
        .expect("analytics enabled");
    let router = sample_rust_boot::app_router(Arc::clone(&ctx)).expect("router builds");
    let server = TestServer::from_app(ctx, router);
    let bearer = token(&["acme-user"], "demo");

    let jwt_response = server
        .get("/api/downstream/jwt/messages")
        .bearer(&bearer)
        .send()
        .await;
    assert_eq!(jwt_response.status_code(), 200);
    let mtls_response = server
        .get("/api/downstream/mtls/messages")
        .bearer(&bearer)
        .send()
        .await;
    assert_eq!(mtls_response.status_code(), 200);

    let api_events = wait_for_events(&api_seen, 2).await;
    let decoded: Vec<sample_rust_boot::analytics::DownstreamAnalyticsEvent> = api_events
        .iter()
        .map(|envelope| envelope.payload_json().expect("API event JSON"))
        .collect();
    assert!(decoded.iter().all(|event| event.user_id == "user-demo"));
    let jwt_url = format!("{downstream_jwt}/api/messages");
    let mtls_url = format!("{downstream_mtls}/api/messages");
    assert_eq!(
        decoded
            .iter()
            .filter(|event| event.downstream_url == jwt_url)
            .count(),
        1,
        "Downstream A emits one event with its URL: {decoded:?}"
    );
    assert_eq!(
        decoded
            .iter()
            .filter(|event| event.downstream_url == mtls_url)
            .count(),
        1,
        "Downstream B emits one event with its URL: {decoded:?}"
    );
    let jwt_body: Value = jwt_response.json_value();
    assert_eq!(jwt_body["service"], "downstream-jwt");
    let mtls_body: Value = mtls_response.json_value();
    assert_eq!(mtls_body["service"], "downstream-mtls");

    api_observer_subscription
        .close()
        .await
        .expect("close API observer");
    api_subscription
        .close()
        .await
        .expect("close API in-app consumer");
    observer_subscription.close().await.expect("close observer");
    subscription.close().await.expect("close in-app consumer");
}
