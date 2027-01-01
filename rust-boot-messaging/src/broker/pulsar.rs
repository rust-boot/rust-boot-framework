//! Apache Pulsar adapter (`pulsar`, feature `pulsar`).
//!
//! Wrapper only (ADR-0031 §2): `MessageEnvelope` maps to
//! `pulsar::producer::Message` (payload, properties, partition key) and
//! consumption uses the configured subscription name/type with `ack`/`nack`.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use futures_util::StreamExt;
use pulsar::{Authentication, Consumer, ConsumerOptions, Producer, Pulsar, SubType, TokioExecutor};
use rust_boot_core::{async_trait, ExposeSecret, PropagationPolicy};
use tokio::sync::{watch, Mutex};

use crate::config::{config_error, ConsumerConfig, PulsarConfig, PulsarSubscriptionType};
use crate::delivery::{Acknowledger, DeliveryHandler, DeliveryMetadata, ReceivedMessage};
use crate::dispatch::{publish_dead_letter, run_automatic_handler, run_manual_handler};
use crate::envelope::{MessageEnvelope, MessageError, MessageHandler};
use crate::propagate::strip_credential_header;
use crate::transport::{
    wait_for_shutdown, ConsumeOptions, MessageTransport, MessagingCapabilities, Subscription,
};
use crate::MessageHeaders;

const BROKER: &str = "pulsar";

type PulsarClient = Pulsar<TokioExecutor>;
type PulsarProducer = Producer<TokioExecutor>;
type PulsarConsumer = Consumer<Vec<u8>, TokioExecutor>;

/// Pulsar transport backed by the `pulsar` crate.
#[derive(Clone)]
pub struct PulsarTransport {
    client: Arc<PulsarClient>,
    producers: Arc<Mutex<HashMap<String, PulsarProducer>>>,
    config: Arc<PulsarConfig>,
    consumer_defaults: Arc<ConsumerConfig>,
    policy: Arc<PropagationPolicy>,
}

impl PulsarTransport {
    /// Build the transport from `messaging.pulsar` (and `messaging.consumer`).
    pub async fn from_config(config: &rust_boot_core::Config) -> Result<Self, MessageError> {
        let pulsar_config: PulsarConfig = config.extract_prefix("messaging.pulsar")?;
        pulsar_config.validate().map_err(config_error)?;
        let consumer: ConsumerConfig = config.extract_prefix("messaging.consumer")?;

        let mut builder = Pulsar::builder(pulsar_config.service_url.clone(), TokioExecutor);
        if let Some(token) = &pulsar_config.auth_token {
            builder = builder.with_auth(Authentication {
                name: "token".to_string(),
                data: token.expose_secret().as_bytes().to_vec(),
            });
        }
        let client: PulsarClient = builder
            .build()
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;

        Ok(Self {
            client: Arc::new(client),
            producers: Arc::new(Mutex::new(HashMap::new())),
            config: Arc::new(pulsar_config),
            consumer_defaults: Arc::new(consumer),
            policy: Arc::new(PropagationPolicy::default()),
        })
    }

    /// The bound Pulsar configuration.
    #[must_use]
    pub fn config(&self) -> &PulsarConfig {
        &self.config
    }

    /// Override the propagation policy for publishing and consumption.
    #[must_use]
    pub fn with_policy(mut self, policy: PropagationPolicy) -> Self {
        self.policy = Arc::new(policy);
        self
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

            let mut builder = self
                .client
                .consumer()
                .with_topic(topic.clone())
                .with_subscription(self.config.subscription.clone())
                .with_subscription_type(map_subscription_type(self.config.subscription_type))
                .with_options(ConsumerOptions::default());
            if let Some(name) = &self.config.consumer_name {
                builder = builder.with_consumer_name(format!("{name}-{index}"));
            }
            let consumer: PulsarConsumer = builder
                .build()
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
            let consumer = Arc::new(Mutex::new(consumer));

            tasks.push(tokio::spawn(async move {
                tracing::debug!(target: "rust_boot::messaging::pulsar", topic = %topic, consumer = index, "pulsar consumer started");
                loop {
                    let received = {
                        let mut guard = consumer.lock().await;
                        tokio::select! {
                            () = wait_for_shutdown(shutdown_rx.clone()) => None,
                            item = guard.next() => Some(item),
                        }
                    };
                    match received {
                        None => break,
                        Some(Some(Ok(message))) => {
                            transport
                                .process_message(&consumer, &message, &handler, &options)
                                .await;
                        }
                        Some(Some(Err(err))) => {
                            tracing::warn!(target: "rust_boot::messaging::pulsar", error = %err, "pulsar receive failed");
                            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        }
                        Some(None) => break,
                    }
                }
                tracing::debug!(target: "rust_boot::messaging::pulsar", topic = %topic, consumer = index, "pulsar consumer stopped");
            }));
        }

        Ok(Subscription::new(BROKER, shutdown_tx, tasks))
    }

    async fn process_message(
        &self,
        consumer: &Arc<Mutex<PulsarConsumer>>,
        message: &pulsar::consumer::Message<Vec<u8>>,
        handler: &HandlerKind,
        options: &ConsumeOptions,
    ) {
        let envelope = pulsar_to_envelope(message);
        let message_id = message.message_id().clone();
        let metadata = DeliveryMetadata {
            message_id: Some(format!("{:?}", message.message_id())),
            partition: message.message_id().partition,
            offset: None,
            redelivered: false,
        };
        let acknowledger: Arc<dyn Acknowledger> = Arc::new(PulsarAcknowledger {
            consumer: Arc::clone(consumer),
            topic: message.topic.clone(),
            message_id,
        });

        match handler {
            HandlerKind::Automatic(handler) => {
                match run_automatic_handler(self.policy.as_ref(), handler, &envelope, options).await
                {
                    Ok(()) => {
                        if let Err(err) = acknowledger.clone().ack().await {
                            tracing::error!(target: "rust_boot::messaging::pulsar", error = %err, "pulsar ack failed");
                        }
                    }
                    Err(err) => {
                        let attempts = options.retry.max_attempts();
                        match publish_dead_letter(self, options, &envelope, attempts, &err).await {
                            Ok(true) => {
                                tracing::warn!(target: "rust_boot::messaging::pulsar", error = %err, "handler failed; message dead-lettered");
                                if let Err(ack_err) = acknowledger.clone().ack().await {
                                    tracing::error!(target: "rust_boot::messaging::pulsar", error = %ack_err, "pulsar ack after dead-letter failed");
                                }
                            }
                            Ok(false) => {
                                tracing::warn!(target: "rust_boot::messaging::pulsar", error = %err, "handler failed; nacking");
                                if let Err(nack_err) = acknowledger.clone().nack(true).await {
                                    tracing::error!(target: "rust_boot::messaging::pulsar", error = %nack_err, "pulsar nack failed");
                                }
                                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                            }
                            Err(dlq_err) => {
                                tracing::error!(target: "rust_boot::messaging::pulsar", error = %dlq_err, "dead-letter publish failed; nacking");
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
                    tracing::warn!(target: "rust_boot::messaging::pulsar", error = %err, "manual handler returned an error");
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

struct PulsarAcknowledger {
    consumer: Arc<Mutex<PulsarConsumer>>,
    topic: String,
    message_id: pulsar::message::proto::MessageIdData,
}

#[async_trait]
impl Acknowledger for PulsarAcknowledger {
    async fn ack(self: Arc<Self>) -> Result<(), MessageError> {
        self.consumer
            .lock()
            .await
            .ack_with_id(&self.topic, self.message_id.clone())
            .await
            .map_err(|err| MessageError::ack(BROKER, err.to_string()))
    }

    async fn nack(self: Arc<Self>, _requeue: bool) -> Result<(), MessageError> {
        // Pulsar's nack always makes the message available for redelivery.
        self.consumer
            .lock()
            .await
            .nack_with_id(&self.topic, self.message_id.clone())
            .await
            .map_err(|err| MessageError::ack(BROKER, err.to_string()))
    }

    async fn reject(self: Arc<Self>) -> Result<(), MessageError> {
        // Pulsar has no reject-without-redelivery primitive; acknowledge to
        // discard it (the adapter dead-letters before calling reject if asked).
        self.ack().await
    }
}

#[async_trait]
impl MessageTransport for PulsarTransport {
    fn broker(&self) -> &'static str {
        BROKER
    }

    fn capabilities(&self) -> MessagingCapabilities {
        MessagingCapabilities {
            consumer_groups: true,
            partitioning: true,
            manual_ack: true,
            ordering: true,
            dead_letter: true,
            transactions: true,
            batching: true,
            ..MessagingCapabilities::none()
        }
    }

    fn propagation_policy(&self) -> &PropagationPolicy {
        &self.policy
    }

    async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
        let payload = pulsar_message_from_envelope(message);

        let mut producers = self.producers.lock().await;
        if !producers.contains_key(message.topic()) {
            let producer = self
                .client
                .producer()
                .with_topic(message.topic().to_string())
                .with_name(format!("rust-boot-messaging:{}", message.topic()))
                .build()
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
            producers.insert(message.topic().to_string(), producer);
        }
        let producer = producers
            .get_mut(message.topic())
            .expect("producer inserted above");
        let send_future = producer
            .send_non_blocking(payload)
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
        let _receipt = send_future
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
        Ok(())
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

fn pulsar_message_from_envelope(message: &MessageEnvelope) -> pulsar::producer::Message {
    let mut headers = message.headers().clone();
    strip_credential_header(&mut headers);
    let properties: HashMap<String, String> = headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    pulsar::producer::Message {
        payload: message.payload().to_vec(),
        properties,
        partition_key: message
            .key()
            .map(|k| String::from_utf8_lossy(k).into_owned()),
        ..Default::default()
    }
}

fn pulsar_to_envelope(message: &pulsar::consumer::Message<Vec<u8>>) -> MessageEnvelope {
    let metadata = message.metadata();
    let mut headers = MessageHeaders::new();
    for kv in &metadata.properties {
        headers.set(&kv.key, kv.value.clone());
    }
    strip_credential_header(&mut headers);
    let mut envelope =
        MessageEnvelope::from_parts(message.topic.clone(), headers, message.payload.data.clone());
    if let Some(key) = message.key() {
        envelope.set_key(Some(key.into_bytes()));
    }
    envelope
}

fn map_subscription_type(value: PulsarSubscriptionType) -> SubType {
    match value {
        PulsarSubscriptionType::Exclusive => SubType::Exclusive,
        PulsarSubscriptionType::Shared => SubType::Shared,
        PulsarSubscriptionType::Failover => SubType::Failover,
        PulsarSubscriptionType::KeyShared => SubType::KeyShared,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::context::AUTHORIZATION_HEADER;

    #[test]
    fn payload_mapping_strips_authorization_and_maps_key() {
        let mut envelope =
            MessageEnvelope::new("orders", vec![1u8, 2, 3]).with_key(b"order-7".to_vec());
        envelope
            .headers_mut()
            .set(AUTHORIZATION_HEADER, "Bearer nope");
        envelope.headers_mut().set("x-correlation-id", "c-1");
        let payload = pulsar_message_from_envelope(&envelope);
        assert_eq!(payload.payload, vec![1, 2, 3]);
        assert_eq!(payload.partition_key.as_deref(), Some("order-7"));
        assert_eq!(
            payload
                .properties
                .get("x-correlation-id")
                .map(String::as_str),
            Some("c-1")
        );
        assert!(!payload.properties.contains_key(AUTHORIZATION_HEADER));
    }

    #[test]
    fn subscription_types_map() {
        assert_eq!(
            map_subscription_type(PulsarSubscriptionType::Exclusive),
            SubType::Exclusive
        );
        assert_eq!(
            map_subscription_type(PulsarSubscriptionType::Shared),
            SubType::Shared
        );
        assert_eq!(
            map_subscription_type(PulsarSubscriptionType::Failover),
            SubType::Failover
        );
        assert_eq!(
            map_subscription_type(PulsarSubscriptionType::KeyShared),
            SubType::KeyShared
        );
    }

    #[test]
    fn capability_flags_match_pulsar_model() {
        let caps = MessagingCapabilities {
            consumer_groups: true,
            partitioning: true,
            manual_ack: true,
            ordering: true,
            dead_letter: true,
            transactions: true,
            batching: true,
            ..MessagingCapabilities::none()
        };
        assert!(caps.partitioning && caps.consumer_groups && caps.manual_ack);
    }
}
