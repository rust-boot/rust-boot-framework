//! Real Kafka integration test for the `kafka` adapter.
//!
//! Run with:
//!
//! ```sh
//! RUST_BOOT_MESSAGING_IT=1 cargo test -p rust-boot-messaging \
//!   --features integration-tests,kafka --test it_kafka -- --nocapture
//! ```
//!
//! Without `RUST_BOOT_MESSAGING_IT=1` the test returns immediately. The Kafka
//! container advertises `localhost:<host_port>` (default `19092`; override with
//! `RUST_BOOT_MESSAGING_IT_KAFKA_PORT` and optionally
//! `RUST_BOOT_MESSAGING_IT_KAFKA_IMAGE`).
#![cfg(all(feature = "integration-tests", feature = "kafka"))]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::{
    config_from_yaml, env_or, skip_unless_enabled, unique_topic, wait_for_tcp, wait_until,
    RecordingHandler, DEFAULT_TIMEOUT,
};
use rust_boot_core::{Config, RequestContext};
use rust_boot_messaging::{
    AcknowledgementMode, ConsumeOptions, DeliveryHandler, KafkaTransport, MessageEnvelope,
    MessageError, MessageHandler, MessageTransport, MessageTransportExt, ReceivedMessage,
};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};

const BROKER_CONTAINER_PORT: u16 = 9092;

fn split_image(spec: &str) -> (String, String) {
    match spec.split_once(':') {
        Some((name, tag)) => (name.to_string(), tag.to_string()),
        None => (spec.to_string(), "latest".to_string()),
    }
}

async fn start_kafka(host_port: u16) -> ContainerAsync<GenericImage> {
    let spec = env_or("RUST_BOOT_MESSAGING_IT_KAFKA_IMAGE", "apache/kafka:3.9.0");
    let (name, tag) = split_image(&spec);
    eprintln!("starting Kafka container {name}:{tag} (host port {host_port})");

    GenericImage::new(name, tag)
        .with_wait_for(WaitFor::message_on_stdout("Kafka Server started"))
        .with_startup_timeout(Duration::from_secs(180))
        .with_mapped_port(host_port, BROKER_CONTAINER_PORT.tcp())
        .with_env_var("KAFKA_NODE_ID", "1")
        .with_env_var("KAFKA_PROCESS_ROLES", "broker,controller")
        .with_env_var(
            "KAFKA_LISTENERS",
            "PLAINTEXT://0.0.0.0:9092,CONTROLLER://0.0.0.0:9093",
        )
        .with_env_var(
            "KAFKA_ADVERTISED_LISTENERS",
            format!("PLAINTEXT://localhost:{host_port},CONTROLLER://localhost:9093"),
        )
        .with_env_var("KAFKA_CONTROLLER_LISTENER_NAMES", "CONTROLLER")
        .with_env_var(
            "KAFKA_LISTENER_SECURITY_PROTOCOL_MAP",
            "CONTROLLER:PLAINTEXT,PLAINTEXT:PLAINTEXT",
        )
        .with_env_var("KAFKA_CONTROLLER_QUORUM_VOTERS", "1@localhost:9093")
        .with_env_var("KAFKA_OFFSETS_TOPIC_REPLICATION_FACTOR", "1")
        .with_env_var("KAFKA_TRANSACTION_STATE_LOG_REPLICATION_FACTOR", "1")
        .with_env_var("KAFKA_TRANSACTION_STATE_LOG_MIN_ISR", "1")
        .with_env_var("KAFKA_GROUP_INITIAL_REBALANCE_DELAY_MS", "0")
        .start()
        .await
        .expect("failed to start Kafka test container")
}

fn kafka_config(
    port: u16,
    group_id: &str,
    acknowledgement: AcknowledgementMode,
    max_attempts: u32,
    dead_letter: Option<&str>,
) -> Config {
    let ack = match acknowledgement {
        AcknowledgementMode::Automatic => "automatic",
        AcknowledgementMode::Manual => "manual",
    };
    let dead_letter_line = match dead_letter {
        Some(dest) => format!("    dead-letter-destination: \"{dest}\"\n"),
        None => String::new(),
    };
    let yaml = format!(
        r#"messaging:
  consumer:
    acknowledgement-mode: {ack}
    concurrency: 1
    retry:
      max-attempts: {max_attempts}
      initial-backoff-ms: 0
      multiplier: 1.0
      max-backoff-ms: 0
{dead_letter_line}  kafka:
    brokers: ["127.0.0.1:{port}"]
    group-id: "{group_id}"
    client-id: "rust-boot-messaging-it"
    auto-offset-reset: earliest
"#
    );
    config_from_yaml(&yaml)
}

async fn round_trip_and_security(port: u16) {
    eprintln!("== kafka: round trip, headers, key, authorization strip, close");
    let topic = unique_topic("it-roundtrip");
    let group = unique_topic("it-group-roundtrip");
    let transport = KafkaTransport::from_config(&kafka_config(
        port,
        &group,
        AcknowledgementMode::Automatic,
        1,
        None,
    ))
    .await
    .expect("KafkaTransport::from_config");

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
    assert_eq!(raw.envelope.headers().get("x-correlation-id"), None);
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
        let metadata = delivery.metadata();
        assert!(
            metadata.message_id.is_some(),
            "Kafka delivery metadata should include a message id"
        );
        assert!(metadata.partition.is_some());
        assert!(metadata.offset.is_some());
        assert_eq!(delivery.envelope().payload(), b"manual-ack");
        delivery.ack().await?;
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

async fn manual_ack(port: u16) {
    eprintln!("== kafka: manual acknowledgement");
    let topic = unique_topic("it-manual-ack");
    let group = unique_topic("it-group-manual-ack");
    let transport = KafkaTransport::from_config(&kafka_config(
        port,
        &group,
        AcknowledgementMode::Manual,
        1,
        None,
    ))
    .await
    .expect("KafkaTransport::from_config");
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

async fn manual_nack_requeue(port: u16) {
    eprintln!("== kafka: manual nack + redelivery");
    let topic = unique_topic("it-manual-nack");
    let group = unique_topic("it-group-manual-nack");
    let transport = KafkaTransport::from_config(&kafka_config(
        port,
        &group,
        AcknowledgementMode::Manual,
        1,
        None,
    ))
    .await
    .expect("KafkaTransport::from_config");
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
    wait_until("nack redelivery", Duration::from_secs(30), || async {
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

async fn retry_policy(port: u16) {
    eprintln!("== kafka: RetryPolicy (fail once, succeed on second attempt)");
    let topic = unique_topic("it-retry");
    let group = unique_topic("it-group-retry");
    let transport = KafkaTransport::from_config(&kafka_config(
        port,
        &group,
        AcknowledgementMode::Automatic,
        2,
        None,
    ))
    .await
    .expect("KafkaTransport::from_config");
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

async fn dead_letter(port: u16) {
    eprintln!("== kafka: DeadLetterPolicy");
    let topic = unique_topic("it-dlq-source");
    let dlq_topic = unique_topic("it-dlq-destination");
    let group = unique_topic("it-group-dlq");
    let dlq_group = unique_topic("it-group-dlq-consumer");

    let dlq_transport = KafkaTransport::from_config(&kafka_config(
        port,
        &dlq_group,
        AcknowledgementMode::Automatic,
        1,
        None,
    ))
    .await
    .expect("DLQ KafkaTransport::from_config");
    let dlq_handler = RecordingHandler::new();
    let dlq_subscription = dlq_transport
        .consume(&dlq_topic, Arc::new(dlq_handler.clone()))
        .await
        .expect("consume DLQ");

    let transport = KafkaTransport::from_config(&kafka_config(
        port,
        &group,
        AcknowledgementMode::Automatic,
        1,
        Some(&dlq_topic),
    ))
    .await
    .expect("source KafkaTransport::from_config");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kafka_broker_conformance() {
    if skip_unless_enabled("kafka") {
        return;
    }
    let port: u16 = env_or("RUST_BOOT_MESSAGING_IT_KAFKA_PORT", "19092")
        .parse()
        .expect("RUST_BOOT_MESSAGING_IT_KAFKA_PORT must be a valid u16");

    let container = start_kafka(port).await;
    wait_for_tcp("127.0.0.1", port, Duration::from_secs(60))
        .await
        .expect("Kafka port should accept connections");

    round_trip_and_security(port).await;
    manual_ack(port).await;
    manual_nack_requeue(port).await;
    retry_policy(port).await;
    dead_letter(port).await;

    container.stop().await.expect("stop Kafka container");
}
