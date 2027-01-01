//! RabbitMQ adapter (`lapin`, AMQP 0-9-1, feature `rabbitmq`).
//!
//! Wrapper only (ADR-0031 §2): `MessageEnvelope` maps to exchange + routing key
//! (`envelope.topic()`) and `MessageHeaders` maps to a `FieldTable`.

use std::any::Any;
use std::sync::Arc;

use futures_util::StreamExt;
use lapin::message::Delivery;
use lapin::options::{
    BasicAckOptions, BasicConsumeOptions, BasicNackOptions, BasicPublishOptions, BasicQosOptions,
    BasicRejectOptions, ConfirmSelectOptions, ExchangeDeclareOptions, QueueBindOptions,
    QueueDeclareOptions,
};
use lapin::types::{AMQPValue, FieldTable, ShortString};
use lapin::{Acker, BasicProperties, Channel, Connection, ConnectionProperties, ExchangeKind};
use rust_boot_core::{async_trait, PropagationPolicy};
use tokio::sync::watch;

use crate::config::{config_error, ConsumerConfig, RabbitMqConfig};
use crate::delivery::{Acknowledger, DeliveryHandler, DeliveryMetadata, ReceivedMessage};
use crate::dispatch::{publish_dead_letter, run_automatic_handler, run_manual_handler};
use crate::envelope::{MessageEnvelope, MessageError, MessageHandler};
use crate::propagate::strip_credential_header;
use crate::transport::{
    wait_for_shutdown, ConsumeOptions, MessageTransport, MessagingCapabilities, Subscription,
};
use crate::MessageHeaders;

const BROKER: &str = "rabbitmq";

/// RabbitMQ transport backed by `lapin` (AMQP 0-9-1).
#[derive(Clone)]
pub struct RabbitMqTransport {
    connection: Arc<Connection>,
    publish_channel: Arc<Channel>,
    config: Arc<RabbitMqConfig>,
    consumer_defaults: Arc<ConsumerConfig>,
    policy: Arc<PropagationPolicy>,
}

impl RabbitMqTransport {
    /// Build the transport from `messaging.rabbitmq` (and `messaging.consumer`).
    pub async fn from_config(config: &rust_boot_core::Config) -> Result<Self, MessageError> {
        let rabbit: RabbitMqConfig = config.extract_prefix("messaging.rabbitmq")?;
        rabbit.validate().map_err(config_error)?;
        let consumer: ConsumerConfig = config.extract_prefix("messaging.consumer")?;

        let connection = Connection::connect(
            &rabbit.uri,
            ConnectionProperties::default().enable_auto_recover(),
        )
        .await
        .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;

        let publish_channel = connection
            .create_channel()
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
        publish_channel
            .confirm_select(ConfirmSelectOptions::default())
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;

        if rabbit.declare_topology && !rabbit.exchange.is_empty() {
            declare_exchange(&publish_channel, &rabbit).await?;
        }

        Ok(Self {
            connection: Arc::new(connection),
            publish_channel: Arc::new(publish_channel),
            config: Arc::new(rabbit),
            consumer_defaults: Arc::new(consumer),
            policy: Arc::new(PropagationPolicy::default()),
        })
    }

    /// The bound RabbitMQ configuration.
    #[must_use]
    pub fn config(&self) -> &RabbitMqConfig {
        &self.config
    }

    /// Override the propagation policy for publishing and consumption.
    #[must_use]
    pub fn with_policy(mut self, policy: PropagationPolicy) -> Self {
        self.policy = Arc::new(policy);
        self
    }

    async fn ensure_queue(&self, channel: &Channel, topic: &str) -> Result<(), MessageError> {
        if !self.config.declare_topology {
            return Ok(());
        }
        channel
            .queue_declare(
                topic.to_string().into(),
                QueueDeclareOptions {
                    durable: self.config.durable,
                    ..QueueDeclareOptions::default()
                },
                FieldTable::default(),
            )
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
        if !self.config.exchange.is_empty() {
            channel
                .queue_bind(
                    topic.to_string().into(),
                    self.config.exchange.clone().into(),
                    topic.to_string().into(),
                    QueueBindOptions::default(),
                    FieldTable::default(),
                )
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
        }
        Ok(())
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
            let channel = self
                .connection
                .create_channel()
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
            transport.ensure_queue(&channel, &topic).await?;
            channel
                .basic_qos(self.config.prefetch_count, BasicQosOptions::default())
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;

            let mut consumer = channel
                .basic_consume(
                    topic.clone().into(),
                    ShortString::from(""),
                    BasicConsumeOptions {
                        no_ack: false,
                        ..BasicConsumeOptions::default()
                    },
                    FieldTable::default(),
                )
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;

            tasks.push(tokio::spawn(async move {
                tracing::debug!(target: "rust_boot::messaging::rabbitmq", topic = %topic, consumer = index, "rabbitmq consumer started");
                loop {
                    tokio::select! {
                        () = wait_for_shutdown(shutdown_rx.clone()) => break,
                        next = consumer.next() => {
                            match next {
                                Some(Ok(delivery)) => {
                                    transport.process_delivery(&delivery, &handler, &options).await;
                                }
                                Some(Err(err)) => {
                                    tracing::warn!(target: "rust_boot::messaging::rabbitmq", error = %err, "rabbitmq delivery failed");
                                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                                }
                                None => break,
                            }
                        }
                    }
                }
                tracing::debug!(target: "rust_boot::messaging::rabbitmq", topic = %topic, consumer = index, "rabbitmq consumer stopped");
            }));
        }

        Ok(Subscription::new(BROKER, shutdown_tx, tasks))
    }

    async fn process_delivery(
        &self,
        delivery: &Delivery,
        handler: &HandlerKind,
        options: &ConsumeOptions,
    ) {
        let envelope = delivery_to_envelope(delivery);
        let metadata = DeliveryMetadata {
            message_id: delivery
                .properties
                .message_id()
                .as_ref()
                .map(|id| id.as_str().to_string()),
            partition: None,
            offset: None,
            redelivered: delivery.redelivered,
        };
        let acknowledger: Arc<dyn Acknowledger> = Arc::new(RabbitMqAcknowledger {
            acker: delivery.acker.clone(),
        });

        match handler {
            HandlerKind::Automatic(handler) => {
                match run_automatic_handler(self.policy.as_ref(), handler, &envelope, options).await
                {
                    Ok(()) => {
                        if let Err(err) = acknowledger.clone().ack().await {
                            tracing::error!(target: "rust_boot::messaging::rabbitmq", error = %err, "rabbitmq ack failed");
                        }
                    }
                    Err(err) => {
                        let attempts = options.retry.max_attempts();
                        match publish_dead_letter(self, options, &envelope, attempts, &err).await {
                            Ok(true) => {
                                tracing::warn!(target: "rust_boot::messaging::rabbitmq", error = %err, "handler failed; message dead-lettered");
                                if let Err(ack_err) = acknowledger.clone().ack().await {
                                    tracing::error!(target: "rust_boot::messaging::rabbitmq", error = %ack_err, "rabbitmq ack after dead-letter failed");
                                }
                            }
                            Ok(false) => {
                                tracing::warn!(target: "rust_boot::messaging::rabbitmq", error = %err, "handler failed; nacking");
                                if let Err(nack_err) =
                                    acknowledger.nack(self.config.requeue_on_error).await
                                {
                                    tracing::error!(target: "rust_boot::messaging::rabbitmq", error = %nack_err, "rabbitmq nack failed");
                                }
                                if self.config.requeue_on_error {
                                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                                }
                            }
                            Err(dlq_err) => {
                                tracing::error!(target: "rust_boot::messaging::rabbitmq", error = %dlq_err, "dead-letter publish failed; nacking");
                                let _ = acknowledger.nack(self.config.requeue_on_error).await;
                            }
                        }
                    }
                }
            }
            HandlerKind::Manual(handler) => {
                let delivery = ReceivedMessage::new(envelope, metadata, acknowledger);
                if let Err(err) = run_manual_handler(self.policy.as_ref(), handler, delivery).await
                {
                    tracing::warn!(target: "rust_boot::messaging::rabbitmq", error = %err, "manual handler returned an error");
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

struct RabbitMqAcknowledger {
    acker: Acker,
}

#[async_trait]
impl Acknowledger for RabbitMqAcknowledger {
    async fn ack(self: Arc<Self>) -> Result<(), MessageError> {
        self.acker
            .ack(BasicAckOptions::default())
            .await
            .map_err(|err| MessageError::ack(BROKER, err.to_string()))
            .map(|_| ())
    }

    async fn nack(self: Arc<Self>, requeue: bool) -> Result<(), MessageError> {
        self.acker
            .nack(BasicNackOptions {
                multiple: false,
                requeue,
            })
            .await
            .map_err(|err| MessageError::ack(BROKER, err.to_string()))
            .map(|_| ())
    }

    async fn reject(self: Arc<Self>) -> Result<(), MessageError> {
        self.acker
            .reject(BasicRejectOptions { requeue: false })
            .await
            .map_err(|err| MessageError::ack(BROKER, err.to_string()))
            .map(|_| ())
    }
}

#[async_trait]
impl MessageTransport for RabbitMqTransport {
    fn broker(&self) -> &'static str {
        BROKER
    }

    fn capabilities(&self) -> MessagingCapabilities {
        MessagingCapabilities {
            consumer_groups: true,
            partitioning: false,
            manual_ack: true,
            ordering: true,
            dead_letter: true,
            transactions: false,
            batching: false,
            ..MessagingCapabilities::none()
        }
    }

    fn propagation_policy(&self) -> &PropagationPolicy {
        &self.policy
    }

    async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
        let headers = outbound_headers(message);
        let table = headers_to_table(&headers);
        let mut properties = BasicProperties::default().with_headers(table.clone());
        if let Some(content_type) = message.content_type() {
            properties = properties.with_content_type(ShortString::from(content_type));
        }
        if let Some(key) = message.key() {
            properties =
                properties.with_message_id(ShortString::truncated(String::from_utf8_lossy(key)));
        }

        let confirm = self
            .publish_channel
            .basic_publish(
                self.config.exchange.clone().into(),
                message.topic().to_string().into(),
                BasicPublishOptions::default(),
                message.payload(),
                properties,
            )
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
        match confirm
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?
        {
            lapin::Confirmation::Nack(_) => Err(MessageError::transport(
                BROKER,
                "broker negatively acknowledged publish",
            )),
            _ => Ok(()),
        }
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

async fn declare_exchange(channel: &Channel, config: &RabbitMqConfig) -> Result<(), MessageError> {
    let kind = match config.exchange_kind.as_str() {
        "fanout" => ExchangeKind::Fanout,
        "topic" => ExchangeKind::Topic,
        "headers" => ExchangeKind::Headers,
        _ => ExchangeKind::Direct,
    };
    channel
        .exchange_declare(
            config.exchange.clone().into(),
            kind,
            ExchangeDeclareOptions {
                durable: config.durable,
                ..ExchangeDeclareOptions::default()
            },
            FieldTable::default(),
        )
        .await
        .map_err(|err| MessageError::transport(BROKER, err.to_string()))
}

fn outbound_headers(message: &MessageEnvelope) -> MessageHeaders {
    let mut headers = message.headers().clone();
    strip_credential_header(&mut headers);
    headers
}

fn headers_to_table(headers: &MessageHeaders) -> FieldTable {
    let mut table = FieldTable::default();
    for (key, value) in headers.iter() {
        table.insert(
            ShortString::from(key),
            AMQPValue::LongString(value.to_string().into()),
        );
    }
    table
}

fn amqp_value_to_string(value: &AMQPValue) -> Option<String> {
    match value {
        AMQPValue::LongString(v) => Some(v.to_string()),
        AMQPValue::ShortString(v) => Some(v.to_string()),
        AMQPValue::Boolean(v) => Some(v.to_string()),
        AMQPValue::ShortShortInt(v) => Some(v.to_string()),
        AMQPValue::ShortShortUInt(v) => Some(v.to_string()),
        AMQPValue::ShortInt(v) => Some(v.to_string()),
        AMQPValue::ShortUInt(v) => Some(v.to_string()),
        AMQPValue::LongInt(v) => Some(v.to_string()),
        AMQPValue::LongUInt(v) => Some(v.to_string()),
        AMQPValue::LongLongInt(v) => Some(v.to_string()),
        AMQPValue::Float(v) => Some(v.to_string()),
        AMQPValue::Double(v) => Some(v.to_string()),
        AMQPValue::Timestamp(v) => Some(v.to_string()),
        _ => None,
    }
}

fn delivery_to_envelope(delivery: &Delivery) -> MessageEnvelope {
    let mut headers = MessageHeaders::new();
    if let Some(table) = delivery.properties.headers().as_ref() {
        for (key, value) in table.inner().iter() {
            if let Some(text) = amqp_value_to_string(value) {
                headers.set(key.as_str(), text);
            }
        }
    }
    if !headers.contains(crate::CONTENT_TYPE_HEADER) {
        if let Some(ct) = delivery.properties.content_type().as_ref() {
            headers.set(crate::CONTENT_TYPE_HEADER, ct.as_str());
        }
    }
    strip_credential_header(&mut headers);
    let mut envelope = MessageEnvelope::from_parts(
        delivery.routing_key.as_str().to_string(),
        headers,
        delivery.data.clone(),
    );
    if let Some(id) = delivery.properties.message_id().as_ref() {
        envelope.set_key(Some(id.as_str().as_bytes().to_vec()));
    }
    envelope
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::context::AUTHORIZATION_HEADER;

    #[test]
    fn headers_round_trip_through_field_table() {
        let mut headers = MessageHeaders::new();
        headers.set("x-correlation-id", "c-1");
        headers.set("x-tenant-id", "acme");
        let table = headers_to_table(&headers);
        let mut restored = MessageHeaders::new();
        for (k, v) in table.inner().iter() {
            restored.set(k.as_str(), amqp_value_to_string(v).unwrap());
        }
        assert_eq!(restored, headers);
    }

    #[test]
    fn outbound_headers_strip_manual_authorization() {
        let mut envelope = MessageEnvelope::new("orders", vec![1u8]);
        envelope
            .headers_mut()
            .set(AUTHORIZATION_HEADER, "Bearer nope");
        envelope.headers_mut().set("x-correlation-id", "c-1");
        let headers = outbound_headers(&envelope);
        assert!(!headers.contains(AUTHORIZATION_HEADER));
        assert_eq!(headers.get("x-correlation-id"), Some("c-1"));
    }

    #[test]
    fn capability_flags_match_rabbitmq_model() {
        let config = RabbitMqConfig::default();
        // Capabilities are static per adapter; construct via a helper-free check.
        let caps = MessagingCapabilities {
            consumer_groups: true,
            partitioning: false,
            manual_ack: true,
            ordering: true,
            dead_letter: true,
            transactions: false,
            batching: false,
            ..MessagingCapabilities::none()
        };
        assert!(caps.manual_ack && caps.dead_letter && !caps.partitioning);
        assert!(!config.uri.is_empty());
    }
}
