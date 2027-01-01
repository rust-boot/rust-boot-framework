//! Shared helpers for the opt-in broker integration tests.
//!
//! Every test binary is gated by `integration-tests` plus its provider feature,
//! and returns immediately unless `RUST_BOOT_MESSAGING_IT=1` is set.

#![allow(dead_code)] // shared across several test binaries

use std::future::Future;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rust_boot_core::{Config, RequestContext};
use rust_boot_messaging::{
    AcknowledgementMode, ConsumeOptions, DeliveryHandler, MessageEnvelope, MessageError,
    MessageHandler, MessageTransport, MessageTransportExt, ReceivedMessage,
};

/// Default timeout for asynchronous broker assertions.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Returns `true` when the caller should skip (env not opted in or provider
/// filtered out). Prints the reason so a skipped test is never silent.
pub fn skip_unless_enabled(provider: &str) -> bool {
    if std::env::var("RUST_BOOT_MESSAGING_IT").as_deref() != Ok("1") {
        eprintln!("skipping {provider} integration test: set RUST_BOOT_MESSAGING_IT=1 to run it");
        return true;
    }
    if let Ok(filter) = std::env::var("RUST_BOOT_MESSAGING_IT_PROVIDERS") {
        let filter = filter.trim();
        if !filter.is_empty()
            && !filter
                .split(',')
                .any(|p| p.trim().eq_ignore_ascii_case(provider))
        {
            eprintln!(
                "skipping {provider} integration test: not selected by RUST_BOOT_MESSAGING_IT_PROVIDERS={filter}"
            );
            return true;
        }
    }
    false
}

/// Read an env var or return the default.
pub fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// Build a deterministic isolated `Config` from YAML.
pub fn config_from_yaml(yaml: &str) -> Config {
    Config::builder()
        .no_files()
        .no_process_env()
        .no_process_args()
        .yaml_str(yaml)
        .build()
        .expect("integration test config")
}

/// Unique topic/queue/address name per call, safe across runs and tests.
pub fn unique_topic(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis();
    format!("{prefix}-{}-{millis}-{n}", std::process::id())
}

/// Poll a TCP endpoint until it accepts connections.
pub async fn wait_for_tcp(host: &str, port: u16, duration: Duration) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        match tokio::net::TcpStream::connect((host, port)).await {
            Ok(_) => return Ok(()),
            Err(err) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(format!(
                        "timed out after {:?} waiting for {host}:{port}: {err}",
                        duration
                    ));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// One message observed by [`RecordingHandler`].
#[derive(Clone, Debug)]
pub struct RecordedMessage {
    pub envelope: MessageEnvelope,
    pub correlation_id: Option<String>,
}

/// A [`MessageHandler`] that records every delivery, including the ambient
/// `RequestContext` correlation id seen inside the handler.
#[derive(Clone, Default)]
pub struct RecordingHandler {
    seen: Arc<tokio::sync::Mutex<Vec<RecordedMessage>>>,
}

impl RecordingHandler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of everything received so far.
    pub async fn messages(&self) -> Vec<RecordedMessage> {
        self.seen.lock().await.clone()
    }

    /// Number of deliveries received so far.
    pub async fn len(&self) -> usize {
        self.seen.lock().await.len()
    }

    /// Wait until at least `expected` deliveries have been recorded.
    pub async fn wait_for_count(
        &self,
        expected: usize,
        duration: Duration,
    ) -> Vec<RecordedMessage> {
        let deadline = tokio::time::Instant::now() + duration;
        loop {
            let seen = self.seen.lock().await.clone();
            if seen.len() >= expected {
                return seen;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "timed out after {:?} waiting for {expected} message(s); received {}",
                    duration,
                    seen.len()
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

#[rust_boot_messaging::async_trait]
impl MessageHandler for RecordingHandler {
    async fn handle(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
        let correlation_id = RequestContext::current().map(|ctx| ctx.correlation_id().to_string());
        self.seen.lock().await.push(RecordedMessage {
            envelope: message.clone(),
            correlation_id,
        });
        Ok(())
    }
}

/// Poll an async predicate until it returns true.
pub async fn wait_until<F, Fut>(label: &str, duration: Duration, mut predicate: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        if predicate().await {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out after {duration:?} waiting for {label}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Inputs for one conformance scenario. Provider test factories translate this into
/// the provider's YAML section.
#[derive(Clone)]
pub struct ConformanceSpec {
    pub provider: &'static str,
    pub port: u16,
    pub group_id: String,
    pub acknowledgement: AcknowledgementMode,
    pub max_attempts: u32,
    pub dead_letter: Option<String>,
}

/// Run the provider-independent conformance scenarios against a transport factory.
///
/// The factory is called once per scenario with a fresh `ConformanceSpec` (unique
/// `group_id`, acknowledgement mode, retry attempts and optional dead-letter
/// destination). It must build a transport connected to the provider.
pub async fn run_conformance<F, Fut>(spec: ConformanceSpec, make_transport: F)
where
    F: Fn(ConformanceSpec) -> Fut,
    Fut: Future<Output = Result<Arc<dyn MessageTransport>, MessageError>>,
{
    println!(
        "== {}: round trip, headers, key, authorization strip, close",
        spec.provider
    );
    round_trip_and_security(&spec, &make_transport).await;
    println!("== {}: manual acknowledgement", spec.provider);
    manual_ack(&spec, &make_transport).await;
    println!("== {}: manual nack + redelivery", spec.provider);
    manual_nack_requeue(&spec, &make_transport).await;
    println!(
        "== {}: RetryPolicy (fail once, succeed on second attempt)",
        spec.provider
    );
    retry_policy(&spec, &make_transport).await;
    println!("== {}: DeadLetterPolicy", spec.provider);
    dead_letter(&spec, &make_transport).await;
}

fn scenario_spec(spec: &ConformanceSpec, suffix: &str) -> ConformanceSpec {
    ConformanceSpec {
        group_id: format!("{}-{suffix}", spec.group_id),
        ..spec.clone()
    }
}

async fn round_trip_and_security<F, Fut>(spec: &ConformanceSpec, make_transport: &F)
where
    F: Fn(ConformanceSpec) -> Fut,
    Fut: Future<Output = Result<Arc<dyn MessageTransport>, MessageError>>,
{
    let scenario = scenario_spec(spec, "roundtrip");
    let transport = make_transport(scenario)
        .await
        .expect("transport factory (roundtrip)");
    let topic = unique_topic("it-roundtrip");
    let handler = RecordingHandler::new();
    let subscription = transport
        .consume(&topic, Arc::new(handler.clone()))
        .await
        .expect("consume");

    let mut envelope =
        MessageEnvelope::new(topic.clone(), b"raw-payload".to_vec()).with_key(b"order-7".to_vec());
    envelope.headers_mut().set("x-custom", "value");
    envelope
        .headers_mut()
        .set("authorization", "Bearer must-not-travel");
    transport.send(&envelope).await.expect("send raw envelope");

    let context = RequestContext::builder()
        .correlation_id("it-correlation-1")
        .build();
    rust_boot_core::with_context(Arc::new(context), async {
        transport
            .emit_json(&topic, &serde_json::json!({ "id": 7 }))
            .await
    })
    .await
    .expect("emit_json in context");

    let messages = handler.wait_for_count(2, DEFAULT_TIMEOUT).await;

    let raw = messages
        .iter()
        .find(|m| m.envelope.payload() == b"raw-payload")
        .expect("raw message received");
    assert_eq!(raw.envelope.topic(), topic);
    assert_eq!(raw.envelope.key(), Some(&b"order-7"[..]));
    assert_eq!(raw.envelope.headers().get("x-custom"), Some("value"));
    assert!(
        !raw.envelope.headers().contains("authorization"),
        "outbound adapter must strip a manually inserted authorization header"
    );
    assert!(
        raw.correlation_id
            .as_deref()
            .is_some_and(|id| !id.is_empty()),
        "consumer mints a correlation id when none was supplied"
    );

    let json = messages
        .iter()
        .find(|m| m.envelope.payload() != b"raw-payload")
        .expect("json message received");
    assert_eq!(json.envelope.topic(), topic);
    assert_eq!(json.envelope.content_type(), Some("application/json"));
    assert_eq!(
        json.envelope.headers().get("x-correlation-id"),
        Some("it-correlation-1")
    );
    assert_eq!(json.correlation_id.as_deref(), Some("it-correlation-1"));
    let body: serde_json::Value = json.envelope.payload_json().expect("json payload");
    assert_eq!(body["id"], 7);

    subscription.close().await.expect("close subscription");
    transport
        .emit(&topic, b"after-close".to_vec())
        .await
        .expect("send after close");
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        handler.len().await,
        2,
        "a closed subscription must not consume further messages"
    );
}

struct ManualAckHandler {
    attempts: Arc<AtomicUsize>,
}

#[rust_boot_messaging::async_trait]
impl DeliveryHandler for ManualAckHandler {
    async fn handle(&self, delivery: ReceivedMessage) -> Result<(), MessageError> {
        assert_eq!(delivery.envelope().payload(), b"manual-ack");
        delivery.ack().await?;
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

async fn manual_ack<F, Fut>(spec: &ConformanceSpec, make_transport: &F)
where
    F: Fn(ConformanceSpec) -> Fut,
    Fut: Future<Output = Result<Arc<dyn MessageTransport>, MessageError>>,
{
    let scenario = scenario_spec(spec, "manual-ack");
    let transport = make_transport(scenario)
        .await
        .expect("transport factory (manual ack)");
    let topic = unique_topic("it-manual-ack");
    let attempts = Arc::new(AtomicUsize::new(0));
    let subscription = transport
        .consume_with(
            &topic,
            Arc::new(ManualAckHandler {
                attempts: Arc::clone(&attempts),
            }),
            ConsumeOptions::default().with_acknowledgement(AcknowledgementMode::Manual),
        )
        .await
        .expect("consume_with manual");
    transport
        .emit(&topic, b"manual-ack".to_vec())
        .await
        .expect("emit");
    wait_until("manual ack delivery", DEFAULT_TIMEOUT, || async {
        attempts.load(Ordering::SeqCst) == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "an acknowledged delivery must not be redelivered"
    );
    subscription.close().await.expect("close subscription");
}

struct NackOnceHandler {
    attempts: Arc<AtomicUsize>,
}

#[rust_boot_messaging::async_trait]
impl DeliveryHandler for NackOnceHandler {
    async fn handle(&self, delivery: ReceivedMessage) -> Result<(), MessageError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt == 1 {
            delivery.nack(true).await
        } else {
            delivery.ack().await
        }
    }
}

async fn manual_nack_requeue<F, Fut>(spec: &ConformanceSpec, make_transport: &F)
where
    F: Fn(ConformanceSpec) -> Fut,
    Fut: Future<Output = Result<Arc<dyn MessageTransport>, MessageError>>,
{
    let scenario = scenario_spec(spec, "manual-nack");
    let transport = make_transport(scenario)
        .await
        .expect("transport factory (manual nack)");
    let topic = unique_topic("it-manual-nack");
    let attempts = Arc::new(AtomicUsize::new(0));
    let subscription = transport
        .consume_with(
            &topic,
            Arc::new(NackOnceHandler {
                attempts: Arc::clone(&attempts),
            }),
            ConsumeOptions::default().with_acknowledgement(AcknowledgementMode::Manual),
        )
        .await
        .expect("consume_with manual");
    transport
        .emit(&topic, b"nack-me".to_vec())
        .await
        .expect("emit");
    wait_until("nack redelivery", DEFAULT_TIMEOUT, || async {
        attempts.load(Ordering::SeqCst) >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "the delivery should be redelivered once, then acked"
    );
    subscription.close().await.expect("close subscription");
}

struct FailOnceHandler {
    attempts: Arc<AtomicUsize>,
}

#[rust_boot_messaging::async_trait]
impl MessageHandler for FailOnceHandler {
    async fn handle(&self, _message: &MessageEnvelope) -> Result<(), MessageError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt == 1 {
            Err(MessageError::Handler {
                topic: "it-retry".to_string(),
                reason: "first attempt fails".to_string(),
            })
        } else {
            Ok(())
        }
    }
}

async fn retry_policy<F, Fut>(spec: &ConformanceSpec, make_transport: &F)
where
    F: Fn(ConformanceSpec) -> Fut,
    Fut: Future<Output = Result<Arc<dyn MessageTransport>, MessageError>>,
{
    let mut scenario = scenario_spec(spec, "retry");
    scenario.max_attempts = 2;
    let transport = make_transport(scenario)
        .await
        .expect("transport factory (retry)");
    let topic = unique_topic("it-retry");
    let attempts = Arc::new(AtomicUsize::new(0));
    let subscription = transport
        .consume(
            &topic,
            Arc::new(FailOnceHandler {
                attempts: Arc::clone(&attempts),
            }),
        )
        .await
        .expect("consume");
    transport
        .emit(&topic, b"retry-me".to_vec())
        .await
        .expect("emit");
    wait_until("retry attempt 2", DEFAULT_TIMEOUT, || async {
        attempts.load(Ordering::SeqCst) == 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "retry stops after the success on attempt 2"
    );
    subscription.close().await.expect("close subscription");
}

struct FailAlwaysHandler {
    attempts: Arc<AtomicUsize>,
}

#[rust_boot_messaging::async_trait]
impl MessageHandler for FailAlwaysHandler {
    async fn handle(&self, _message: &MessageEnvelope) -> Result<(), MessageError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Err(MessageError::Handler {
            topic: "it-dlq".to_string(),
            reason: "boom".to_string(),
        })
    }
}

async fn dead_letter<F, Fut>(spec: &ConformanceSpec, make_transport: &F)
where
    F: Fn(ConformanceSpec) -> Fut,
    Fut: Future<Output = Result<Arc<dyn MessageTransport>, MessageError>>,
{
    let topic = unique_topic("it-dlq-source");
    let dlq_topic = unique_topic("it-dlq-destination");
    let scenario = scenario_spec(spec, "dlq");
    let dlq_scenario = scenario_spec(spec, "dlq-consumer");

    let dlq_transport = make_transport(dlq_scenario)
        .await
        .expect("transport factory (DLQ consumer)");
    let dlq_handler = RecordingHandler::new();
    let dlq_subscription = dlq_transport
        .consume(&dlq_topic, Arc::new(dlq_handler.clone()))
        .await
        .expect("consume DLQ");

    let source_scenario = ConformanceSpec {
        max_attempts: 1,
        dead_letter: Some(dlq_topic.clone()),
        ..scenario
    };
    let transport = make_transport(source_scenario)
        .await
        .expect("transport factory (DLQ source)");
    let source_attempts = Arc::new(AtomicUsize::new(0));
    let source_subscription = transport
        .consume(
            &topic,
            Arc::new(FailAlwaysHandler {
                attempts: Arc::clone(&source_attempts),
            }),
        )
        .await
        .expect("consume source");

    let mut envelope = MessageEnvelope::new(topic.clone(), b"dead-letter-me".to_vec());
    envelope.headers_mut().set("x-custom", "keep");
    envelope
        .headers_mut()
        .set("authorization", "Bearer must-not-travel");
    transport.send(&envelope).await.expect("send source");

    let messages = dlq_handler.wait_for_count(1, DEFAULT_TIMEOUT).await;
    let dlq = &messages[0];
    assert_eq!(source_attempts.load(Ordering::SeqCst), 1);
    assert_eq!(dlq.envelope.topic(), dlq_topic);
    assert_eq!(dlq.envelope.payload(), b"dead-letter-me");
    assert_eq!(dlq.envelope.headers().get("x-custom"), Some("keep"));
    assert!(
        !dlq.envelope.headers().contains("authorization"),
        "dead-letter envelope must not carry credentials"
    );
    assert_eq!(
        dlq.envelope.headers().get("x-original-topic"),
        Some(topic.as_str())
    );
    assert_eq!(dlq.envelope.headers().get("x-delivery-attempts"), Some("1"));
    let reason = dlq
        .envelope
        .headers()
        .get("x-dead-letter-reason")
        .expect("dead-letter reason header");
    assert!(reason.contains("boom"), "unexpected reason: {reason}");

    source_subscription.close().await.expect("close source");
    dlq_subscription.close().await.expect("close DLQ");
}
