//! Kafka / Confluent Kafka adapter (`rdkafka`, feature `kafka`).
//!
//! Wrapper only (ADR-0031 §2): this module maps `MessageEnvelope` to
//! librdkafka records and back, and delegates all protocol work to `rdkafka`.
//! Confluent Cloud uses the same struct with `sasl_ssl`/`PLAIN` configuration.

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use rdkafka::config::ClientConfig;
use rdkafka::consumer::{CommitMode, Consumer, StreamConsumer};
use rdkafka::message::{BorrowedMessage, Header, Headers, Message, OwnedHeaders};
use rdkafka::producer::{FutureProducer, FutureRecord};
use rdkafka::topic_partition_list::{Offset, TopicPartitionList};
use rust_boot_core::{async_trait, ExposeSecret, PropagationPolicy};
use tokio::sync::watch;

use crate::config::{config_error, ConsumerConfig, KafkaConfig};
use crate::delivery::{Acknowledger, DeliveryHandler, DeliveryMetadata, ReceivedMessage};
use crate::dispatch::{publish_dead_letter, run_automatic_handler, run_manual_handler};
use crate::envelope::{MessageEnvelope, MessageError, MessageHandler};
use crate::propagate::strip_credential_header;
use crate::transport::{
    wait_for_shutdown, ConsumeOptions, MessageTransport, MessagingCapabilities, Subscription,
};
use crate::MessageHeaders;

const BROKER: &str = "kafka";

/// Kafka / Confluent transport backed by `rdkafka`.
///
/// Cloneable and cheap to clone (all fields are `Arc`-shared).
#[derive(Clone)]
pub struct KafkaTransport {
    producer: Arc<FutureProducer>,
    client_config: Arc<ClientConfig>,
    config: Arc<KafkaConfig>,
    consumer_defaults: Arc<ConsumerConfig>,
    policy: Arc<PropagationPolicy>,
}

impl KafkaTransport {
    /// Build the transport from `messaging.kafka` (and `messaging.consumer`).
    pub async fn from_config(config: &rust_boot_core::Config) -> Result<Self, MessageError> {
        let kafka: KafkaConfig = config.extract_prefix("messaging.kafka")?;
        kafka.validate().map_err(config_error)?;
        let consumer: ConsumerConfig = config.extract_prefix("messaging.consumer")?;

        let producer_config = build_base_client_config(&kafka);
        let consumer_config = build_consumer_config(&kafka);
        let producer: FutureProducer = producer_config
            .create()
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;

        Ok(Self {
            producer: Arc::new(producer),
            client_config: Arc::new(consumer_config),
            config: Arc::new(kafka),
            consumer_defaults: Arc::new(consumer),
            policy: Arc::new(PropagationPolicy::default()),
        })
    }

    /// The bound Kafka configuration.
    #[must_use]
    pub fn config(&self) -> &KafkaConfig {
        &self.config
    }

    /// Override the propagation policy for both publishing and consumption.
    #[must_use]
    pub fn with_policy(mut self, policy: PropagationPolicy) -> Self {
        self.policy = Arc::new(policy);
        self
    }

    /// Send a message to an explicit partition (Kafka-specific extension).
    pub async fn send_to_partition(
        &self,
        topic: &str,
        partition: i32,
        message: &MessageEnvelope,
    ) -> Result<(), MessageError> {
        let mut record = self.topic_record(topic, message);
        record = record.partition(partition);
        self.produce(record).await
    }

    fn topic_record<'a>(
        &self,
        topic: &'a str,
        message: &'a MessageEnvelope,
    ) -> FutureRecord<'a, [u8], [u8]> {
        let headers = outbound_headers(message);
        let mut owned = OwnedHeaders::new_with_capacity(headers.len());
        for (key, value) in headers.iter() {
            owned = owned.insert(Header {
                key,
                value: Some(value),
            });
        }
        let mut record = FutureRecord::<[u8], [u8]>::to(topic)
            .payload(message.payload())
            .headers(owned);
        if let Some(key) = message.key() {
            record = record.key(key);
        }
        record
    }

    async fn produce(&self, record: FutureRecord<'_, [u8], [u8]>) -> Result<(), MessageError> {
        match self.producer.send(record, Duration::from_secs(30)).await {
            Ok(delivery) => {
                tracing::debug!(
                    target: "rust_boot::messaging::kafka",
                    partition = delivery.partition,
                    offset = delivery.offset,
                    "kafka message delivered"
                );
                Ok(())
            }
            Err((err, _)) => Err(MessageError::transport(BROKER, err.to_string())),
        }
    }

    async fn start_consumer(
        &self,
        topic: &str,
        handler: HandlerKind,
        options: ConsumeOptions,
        concurrency: usize,
    ) -> Result<Subscription, MessageError> {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut tasks = Vec::with_capacity(concurrency.max(1));

        for index in 0..concurrency.max(1) {
            let transport = self.clone();
            let topic = topic.to_string();
            let handler = handler.clone();
            let options = options.clone();
            let shutdown_rx = shutdown_rx.clone();
            let client_config = (*self.client_config).clone();
            let consumer: StreamConsumer = client_config
                .create()
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
            consumer
                .subscribe(&[topic.as_str()])
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
            let consumer = Arc::new(consumer);

            tasks.push(tokio::spawn(async move {
                tracing::debug!(target: "rust_boot::messaging::kafka", topic = %topic, consumer = index, "kafka consumer started");
                loop {
                    tokio::select! {
                        () = wait_for_shutdown(shutdown_rx.clone()) => break,
                        result = consumer.recv() => {
                            match result {
                                Ok(message) => {
                                    transport.process_message(&consumer, &message, &handler, &options).await;
                                }
                                Err(rdkafka::error::KafkaError::Canceled) => break,
                                Err(err) => {
                                    tracing::warn!(target: "rust_boot::messaging::kafka", error = %err, "kafka receive failed");
                                    tokio::time::sleep(Duration::from_millis(200)).await;
                                }
                            }
                        }
                    }
                }
                tracing::debug!(target: "rust_boot::messaging::kafka", topic = %topic, consumer = index, "kafka consumer stopped");
            }));
        }

        Ok(Subscription::new(BROKER, shutdown_tx, tasks))
    }

    async fn process_message(
        &self,
        consumer: &Arc<StreamConsumer>,
        message: &BorrowedMessage<'_>,
        handler: &HandlerKind,
        options: &ConsumeOptions,
    ) {
        let envelope = kafka_to_envelope(message);
        let metadata = DeliveryMetadata {
            message_id: Some(format!(
                "{}:{}:{}",
                message.topic(),
                message.partition(),
                message.offset()
            )),
            partition: Some(message.partition()),
            offset: Some(message.offset()),
            redelivered: false,
        };
        let acknowledger: Arc<dyn Acknowledger> = Arc::new(KafkaAcknowledger {
            consumer: Arc::clone(consumer),
            topic: message.topic().to_string(),
            partition: message.partition(),
            offset: message.offset(),
        });

        match handler {
            HandlerKind::Automatic(handler) => {
                match run_automatic_handler(self.policy.as_ref(), handler, &envelope, options).await
                {
                    Ok(()) => {
                        if let Err(err) = acknowledger.clone().ack().await {
                            tracing::error!(target: "rust_boot::messaging::kafka", error = %err, "kafka commit failed");
                        }
                    }
                    Err(err) => {
                        let attempts = options.retry.max_attempts();
                        match publish_dead_letter(self, options, &envelope, attempts, &err).await {
                            Ok(true) => {
                                tracing::warn!(target: "rust_boot::messaging::kafka", error = %err, "handler failed; message dead-lettered");
                                if let Err(ack_err) = acknowledger.clone().ack().await {
                                    tracing::error!(target: "rust_boot::messaging::kafka", error = %ack_err, "kafka commit after dead-letter failed");
                                }
                            }
                            Ok(false) => {
                                tracing::warn!(target: "rust_boot::messaging::kafka", error = %err, "handler failed; no dead-letter destination, rewinding offset");
                                if let Err(nack_err) = acknowledger.nack(true).await {
                                    tracing::error!(target: "rust_boot::messaging::kafka", error = %nack_err, "kafka seek failed");
                                }
                                tokio::time::sleep(Duration::from_millis(500)).await;
                            }
                            Err(dlq_err) => {
                                tracing::error!(target: "rust_boot::messaging::kafka", error = %dlq_err, "dead-letter publish failed; rewinding offset");
                                let _ = acknowledger.nack(true).await;
                            }
                        }
                    }
                }
            }
            HandlerKind::Manual(handler) => {
                let delivery = ReceivedMessage::new(envelope, metadata, acknowledger);
                if let Err(err) = run_manual_handler(self.policy.as_ref(), handler, delivery).await
                {
                    tracing::warn!(target: "rust_boot::messaging::kafka", error = %err, "manual handler returned an error");
                }
            }
        }
    }
}

#[derive(Clone)]
enum HandlerKind {
    Automatic(Arc<dyn MessageHandler>),
    Manual(Arc<dyn DeliveryHandler>),
}

struct KafkaAcknowledger {
    consumer: Arc<StreamConsumer>,
    topic: String,
    partition: i32,
    offset: i64,
}

impl KafkaAcknowledger {
    fn offsets(&self) -> Result<TopicPartitionList, MessageError> {
        let mut list = TopicPartitionList::new();
        list.add_partition_offset(
            &self.topic,
            self.partition,
            Offset::Offset(self.offset.saturating_add(1)),
        )
        .map_err(|err| MessageError::ack(BROKER, err.to_string()))?;
        Ok(list)
    }
}

#[async_trait]
impl Acknowledger for KafkaAcknowledger {
    async fn ack(self: Arc<Self>) -> Result<(), MessageError> {
        let list = self.offsets()?;
        self.consumer
            .commit(&list, CommitMode::Sync)
            .map_err(|err| MessageError::ack(BROKER, err.to_string()))
    }

    async fn nack(self: Arc<Self>, requeue: bool) -> Result<(), MessageError> {
        if requeue {
            self.consumer
                .seek(
                    &self.topic,
                    self.partition,
                    Offset::Offset(self.offset),
                    Duration::from_secs(5),
                )
                .map_err(|err| MessageError::ack(BROKER, err.to_string()))
        } else {
            self.ack().await
        }
    }

    async fn reject(self: Arc<Self>) -> Result<(), MessageError> {
        // Kafka has no reject primitive: mark the offset consumed (or the adapter
        // dead-letters before calling this).
        self.ack().await
    }
}

#[async_trait]
impl MessageTransport for KafkaTransport {
    fn broker(&self) -> &'static str {
        BROKER
    }

    fn capabilities(&self) -> MessagingCapabilities {
        MessagingCapabilities {
            consumer_groups: true,
            partitioning: true,
            manual_ack: true,
            ordering: true,
            dead_letter: false,
            transactions: true,
            batching: true,
            ..MessagingCapabilities::none()
        }
    }

    fn propagation_policy(&self) -> &PropagationPolicy {
        &self.policy
    }

    async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
        let record = self.topic_record(message.topic(), message);
        self.produce(record).await
    }

    async fn consume(
        &self,
        topic: &str,
        handler: Arc<dyn MessageHandler>,
    ) -> Result<Subscription, MessageError> {
        let options = self.consumer_defaults.to_consume_options();
        let concurrency = options.concurrency.max(1);
        self.start_consumer(topic, HandlerKind::Automatic(handler), options, concurrency)
            .await
    }

    async fn consume_with(
        &self,
        topic: &str,
        handler: Arc<dyn DeliveryHandler>,
        options: ConsumeOptions,
    ) -> Result<Subscription, MessageError> {
        let concurrency = options.concurrency.max(1);
        self.start_consumer(topic, HandlerKind::Manual(handler), options, concurrency)
            .await
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn build_base_client_config(config: &KafkaConfig) -> ClientConfig {
    let mut client = ClientConfig::new();
    client
        .set("bootstrap.servers", config.brokers.join(","))
        .set("client.id", config.client_id.as_str());
    if let Some(value) = &config.security_protocol {
        client.set("security.protocol", value.as_str());
    }
    if let Some(value) = &config.sasl_mechanism {
        client.set("sasl.mechanism", value.as_str());
    }
    if let Some(value) = &config.sasl_username {
        client.set("sasl.username", value.as_str());
    }
    if let Some(value) = &config.sasl_password {
        client.set("sasl.password", value.expose_secret());
    }
    if let Some(value) = &config.ssl_ca_location {
        client.set("ssl.ca.location", value.as_str());
    }
    for (key, value) in &config.extra {
        client.set(key.as_str(), value.as_str());
    }
    client
}

fn build_consumer_config(config: &KafkaConfig) -> ClientConfig {
    let mut client = build_base_client_config(config);
    client
        .set("group.id", config.group_id.as_str())
        .set("enable.auto.commit", "false")
        .set("auto.offset.reset", config.auto_offset_reset.as_str());
    client
}

fn outbound_headers(message: &MessageEnvelope) -> MessageHeaders {
    let mut headers = message.headers().clone();
    strip_credential_header(&mut headers);
    headers
}

fn kafka_to_envelope(message: &BorrowedMessage<'_>) -> MessageEnvelope {
    let mut headers = MessageHeaders::new();
    if let Some(owned) = message.headers() {
        for header in owned.iter() {
            if let Some(value) = header.value {
                headers.set(header.key, String::from_utf8_lossy(value).into_owned());
            }
        }
    }
    strip_credential_header(&mut headers);
    let payload = message.payload().unwrap_or_default().to_vec();
    let mut envelope = MessageEnvelope::from_parts(message.topic().to_string(), headers, payload);
    if let Some(key) = message.key() {
        envelope.set_key(Some(key.to_vec()));
    }
    envelope
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retry::{RetryPolicy, DEAD_LETTER_ATTEMPTS};
    use rust_boot_core::context::AUTHORIZATION_HEADER;
    use rust_boot_core::{RequestContext, SecretString};

    fn test_transport() -> KafkaTransport {
        let client = ClientConfig::new();
        let producer: FutureProducer = client.create().unwrap();
        KafkaTransport {
            producer: Arc::new(producer),
            client_config: Arc::new(client),
            config: Arc::new(KafkaConfig {
                brokers: vec!["localhost:9092".into()],
                ..KafkaConfig::default()
            }),
            consumer_defaults: Arc::new(ConsumerConfig::default()),
            policy: Arc::new(PropagationPolicy::default()),
        }
    }

    #[test]
    fn capabilities_match_kafka_model() {
        let caps = test_transport().capabilities();
        assert!(caps.consumer_groups);
        assert!(caps.partitioning);
        assert!(caps.manual_ack);
        assert!(caps.ordering);
        assert!(!caps.dead_letter);
        assert!(caps.transactions);
    }

    #[test]
    fn outbound_headers_strip_authorization_even_if_manually_inserted() {
        let mut envelope = MessageEnvelope::new("orders", vec![1u8]);
        envelope
            .headers_mut()
            .set(AUTHORIZATION_HEADER, "Bearer should-not-leave");
        envelope.headers_mut().set("x-correlation-id", "c-1");
        let headers = outbound_headers(&envelope);
        assert!(!headers.contains(AUTHORIZATION_HEADER));
        assert_eq!(headers.get("x-correlation-id"), Some("c-1"));
    }

    #[test]
    fn client_config_maps_kafka_fields_and_extra() {
        let mut cfg = KafkaConfig {
            brokers: vec!["a:9092".into(), "b:9092".into()],
            group_id: "g".into(),
            security_protocol: Some("sasl_ssl".into()),
            sasl_mechanism: Some("PLAIN".into()),
            sasl_username: Some("user".into()),
            sasl_password: Some(SecretString::from("pw".to_string())),
            ..KafkaConfig::default()
        };
        cfg.extra.insert("fetch.wait.max.ms".into(), "500".into());
        let producer = format!("{:?}", build_base_client_config(&cfg));
        assert!(producer.contains("a:9092,b:9092"), "{producer}");
        assert!(producer.contains("sasl_ssl"), "{producer}");
        assert!(producer.contains("fetch.wait.max.ms"), "{producer}");
        assert!(
            !producer.contains("pw"),
            "password must not appear in Debug"
        );
        assert!(
            !producer.contains("group.id"),
            "producer config must not carry consumer-only properties"
        );

        let consumer = format!("{:?}", build_consumer_config(&cfg));
        assert!(consumer.contains("group.id"), "{consumer}");
        assert!(consumer.contains("enable.auto.commit"), "{consumer}");
        assert!(consumer.contains("auto.offset.reset"), "{consumer}");
    }

    #[test]
    fn message_transport_ext_stamps_context() {
        let transport = test_transport();
        let mut seen = None;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            // A recording send is not possible without a broker; assert the
            // stamping helper via publish_headers instead.
            let ctx = RequestContext::builder().correlation_id("k-1").build();
            let stamped = crate::publish_headers(transport.propagation_policy(), &ctx);
            seen = stamped.get("x-correlation-id").map(str::to_string);
        });
        assert_eq!(seen.as_deref(), Some("k-1"));
    }

    #[test]
    fn retry_policy_defaults_used_by_consumer_defaults() {
        let opts = ConsumerConfig::default().to_consume_options();
        assert_eq!(opts.retry.max_attempts(), 1);
        assert_eq!(
            opts.retry.delay_for_attempt(1),
            RetryPolicy::default().delay_for_attempt(1)
        );
    }

    #[test]
    fn dead_letter_constants_are_stable() {
        assert_eq!(DEAD_LETTER_ATTEMPTS, "x-delivery-attempts");
    }
}
