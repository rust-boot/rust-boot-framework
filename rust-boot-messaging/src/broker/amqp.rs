//! AMQP 1.0 adapter (`fe2o3-amqp`, feature `amqp`; also backed by the
//! `activemq` alias).
//!
//! Wrapper only (ADR-0031 §2): `MessageEnvelope` maps to an AMQP 1.0 message
//! with a binary data body, `MessageHeaders` maps to `application-properties`
//! (plus the `content-type` property), and delivery settlement maps to
//! `accept`/`release`/`reject`.

use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use fe2o3_amqp::connection::ConnectionHandle;
use fe2o3_amqp::link::delivery::{Delivery, DeliveryInfo};
use fe2o3_amqp::session::SessionHandle;
use fe2o3_amqp::types::messaging::{ApplicationProperties, Data, Message, MessageId, Properties};
use fe2o3_amqp::types::primitives::SimpleValue;
use fe2o3_amqp::{Connection, Receiver, Sender, Session};
use rust_boot_core::{async_trait, PropagationPolicy};
use tokio::sync::{watch, Mutex};

use crate::config::{config_error, AmqpConfig, ConsumerConfig};
use crate::delivery::{Acknowledger, DeliveryHandler, DeliveryMetadata, ReceivedMessage};
use crate::dispatch::{publish_dead_letter, run_automatic_handler, run_manual_handler};
use crate::envelope::{MessageEnvelope, MessageError, MessageHandler};
use crate::propagate::strip_credential_header;
use crate::transport::{
    wait_for_shutdown, ConsumeOptions, MessageTransport, MessagingCapabilities, Subscription,
};
use crate::MessageHeaders;

const BROKER: &str = "amqp";

struct AmqpPublisher {
    /// Kept alive for the lifetime of the session/senders.
    _connection: ConnectionHandle<()>,
    session: SessionHandle<()>,
    senders: HashMap<String, Sender>,
}

/// AMQP 1.0 transport backed by `fe2o3-amqp`.
#[derive(Clone)]
pub struct AmqpTransport {
    publisher: Arc<Mutex<AmqpPublisher>>,
    config: Arc<AmqpConfig>,
    consumer_defaults: Arc<ConsumerConfig>,
    policy: Arc<PropagationPolicy>,
    link_counter: Arc<AtomicU64>,
}

impl AmqpTransport {
    /// Build the transport from `messaging.amqp` (and `messaging.consumer`).
    pub async fn from_config(config: &rust_boot_core::Config) -> Result<Self, MessageError> {
        let amqp: AmqpConfig = config.extract_prefix("messaging.amqp")?;
        amqp.validate().map_err(config_error)?;
        let consumer: ConsumerConfig = config.extract_prefix("messaging.consumer")?;

        let mut connection = Connection::builder()
            .container_id(amqp.container_id.clone())
            .open(amqp.url.as_str())
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
        let session = Session::begin(&mut connection)
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;

        Ok(Self {
            publisher: Arc::new(Mutex::new(AmqpPublisher {
                _connection: connection,
                session,
                senders: HashMap::new(),
            })),
            config: Arc::new(amqp),
            consumer_defaults: Arc::new(consumer),
            policy: Arc::new(PropagationPolicy::default()),
            link_counter: Arc::new(AtomicU64::new(0)),
        })
    }

    /// The bound AMQP configuration.
    #[must_use]
    pub fn config(&self) -> &AmqpConfig {
        &self.config
    }

    /// Override the propagation policy for publishing and consumption.
    #[must_use]
    pub fn with_policy(mut self, policy: PropagationPolicy) -> Self {
        self.policy = Arc::new(policy);
        self
    }

    fn address_for(&self, topic: &str) -> String {
        match &self.config.address_prefix {
            Some(prefix) if !prefix.is_empty() => format!("{prefix}{topic}"),
            _ => topic.to_string(),
        }
    }

    fn next_link_name(&self, topic: &str) -> String {
        let n = self.link_counter.fetch_add(1, Ordering::Relaxed);
        let prefix = self
            .config
            .link_prefix
            .as_deref()
            .unwrap_or("rust-boot-amqp");
        format!("{prefix}:{topic}:{n}")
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
        let address = self.address_for(topic);

        for index in 0..concurrency.max(1) {
            let transport = self.clone();
            let topic = topic.to_string();
            let address = address.clone();
            let handler = handler.clone();
            let options = options.clone();
            let shutdown_rx = shutdown_rx.clone();
            let link_name = self.next_link_name(&topic);

            let mut connection = Connection::builder()
                .container_id(self.config.container_id.clone())
                .open(self.config.url.as_str())
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
            let mut session = Session::begin(&mut connection)
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
            let receiver = Receiver::attach(&mut session, link_name, address.as_str())
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
            let receiver = Arc::new(Mutex::new(receiver));

            tasks.push(tokio::spawn(async move {
                tracing::debug!(target: "rust_boot::messaging::amqp", topic = %topic, consumer = index, "amqp consumer started");
                // Keep the connection and session alive for the life of the loop.
                let _connection = connection;
                let _session = session;
                loop {
                    let received = {
                        let mut guard = receiver.lock().await;
                        tokio::select! {
                            () = wait_for_shutdown(shutdown_rx.clone()) => None,
                            result = guard.recv::<Data>() => Some(result),
                        }
                    };
                    match received {
                        None => break,
                        Some(Ok(delivery)) => {
                            transport
                                .process_delivery(&receiver, &delivery, &handler, &options, &topic)
                                .await;
                        }
                        Some(Err(err)) => {
                            tracing::warn!(target: "rust_boot::messaging::amqp", error = %err, "amqp receive failed");
                            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        }
                    }
                }
                tracing::debug!(target: "rust_boot::messaging::amqp", topic = %topic, consumer = index, "amqp consumer stopped");
            }));
        }

        Ok(Subscription::new(BROKER, shutdown_tx, tasks))
    }

    async fn process_delivery(
        &self,
        receiver: &Arc<Mutex<Receiver>>,
        delivery: &Delivery<Data>,
        handler: &HandlerKind,
        options: &ConsumeOptions,
        topic: &str,
    ) {
        let message_id = delivery
            .message()
            .properties
            .as_ref()
            .and_then(|p| p.message_id.as_ref())
            .map(message_id_to_string);
        let envelope = amqp_to_envelope(delivery, topic);
        let delivery_info = DeliveryInfo::from(delivery);
        let metadata = DeliveryMetadata {
            message_id,
            partition: None,
            offset: None,
            redelivered: false,
        };
        let acknowledger: Arc<dyn Acknowledger> = Arc::new(AmqpAcknowledger {
            receiver: Arc::clone(receiver),
            delivery_info,
        });

        match handler {
            HandlerKind::Automatic(handler) => {
                match run_automatic_handler(self.policy.as_ref(), handler, &envelope, options).await
                {
                    Ok(()) => {
                        if let Err(err) = acknowledger.clone().ack().await {
                            tracing::error!(target: "rust_boot::messaging::amqp", error = %err, "amqp accept failed");
                        }
                    }
                    Err(err) => {
                        let attempts = options.retry.max_attempts();
                        match publish_dead_letter(self, options, &envelope, attempts, &err).await {
                            Ok(true) => {
                                tracing::warn!(target: "rust_boot::messaging::amqp", error = %err, "handler failed; message dead-lettered");
                                if let Err(ack_err) = acknowledger.clone().ack().await {
                                    tracing::error!(target: "rust_boot::messaging::amqp", error = %ack_err, "amqp accept after dead-letter failed");
                                }
                            }
                            Ok(false) => {
                                tracing::warn!(target: "rust_boot::messaging::amqp", error = %err, "handler failed; settling with error");
                                let settle = acknowledger
                                    .clone()
                                    .nack(self.config.settle_on_error == "release")
                                    .await;
                                if let Err(settle_err) = settle {
                                    tracing::error!(target: "rust_boot::messaging::amqp", error = %settle_err, "amqp settlement failed");
                                }
                            }
                            Err(dlq_err) => {
                                tracing::error!(target: "rust_boot::messaging::amqp", error = %dlq_err, "dead-letter publish failed; settling with error");
                                let _ = acknowledger
                                    .clone()
                                    .nack(self.config.settle_on_error == "release")
                                    .await;
                            }
                        }
                    }
                }
            }
            HandlerKind::Manual(handler) => {
                let delivery = ReceivedMessage::new(envelope, metadata, acknowledger);
                if let Err(err) = run_manual_handler(self.policy.as_ref(), handler, delivery).await
                {
                    tracing::warn!(target: "rust_boot::messaging::amqp", error = %err, "manual handler returned an error");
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

struct AmqpAcknowledger {
    receiver: Arc<Mutex<Receiver>>,
    delivery_info: DeliveryInfo,
}

#[async_trait]
impl Acknowledger for AmqpAcknowledger {
    async fn ack(self: Arc<Self>) -> Result<(), MessageError> {
        self.receiver
            .lock()
            .await
            .accept(self.delivery_info.clone())
            .await
            .map_err(|err| MessageError::ack(BROKER, err.to_string()))
    }

    async fn nack(self: Arc<Self>, requeue: bool) -> Result<(), MessageError> {
        let receiver = self.receiver.lock().await;
        if requeue {
            receiver
                .release(self.delivery_info.clone())
                .await
                .map_err(|err| MessageError::ack(BROKER, err.to_string()))
        } else {
            receiver
                .reject(self.delivery_info.clone(), None)
                .await
                .map_err(|err| MessageError::ack(BROKER, err.to_string()))
        }
    }

    async fn reject(self: Arc<Self>) -> Result<(), MessageError> {
        self.receiver
            .lock()
            .await
            .reject(self.delivery_info.clone(), None)
            .await
            .map_err(|err| MessageError::ack(BROKER, err.to_string()))
    }
}

#[async_trait]
impl MessageTransport for AmqpTransport {
    fn broker(&self) -> &'static str {
        BROKER
    }

    fn capabilities(&self) -> MessagingCapabilities {
        MessagingCapabilities {
            consumer_groups: true,
            partitioning: false,
            manual_ack: true,
            ordering: true,
            dead_letter: false,
            transactions: false,
            batching: true,
            ..MessagingCapabilities::none()
        }
    }

    fn propagation_policy(&self) -> &PropagationPolicy {
        &self.policy
    }

    async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
        let mut publisher = self.publisher.lock().await;
        let address = self.address_for(message.topic());
        if !publisher.senders.contains_key(&address) {
            let link_name = self.next_link_name(&address);
            let sender = Sender::attach(&mut publisher.session, link_name, address.as_str())
                .await
                .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
            publisher.senders.insert(address.clone(), sender);
        }
        let sender = publisher
            .senders
            .get_mut(&address)
            .expect("sender inserted above");
        let amqp_message = envelope_to_amqp_message(message);
        let outcome = sender
            .send(amqp_message)
            .await
            .map_err(|err| MessageError::transport(BROKER, err.to_string()))?;
        outcome
            .accepted_or_else(|other| format!("broker returned non-accepted outcome: {other:?}"))
            .map(|_| ())
            .map_err(|reason| MessageError::transport(BROKER, reason))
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

fn envelope_to_amqp_message(message: &MessageEnvelope) -> Message<Data> {
    let mut headers = message.headers().clone();
    strip_credential_header(&mut headers);

    let mut app_props = ApplicationProperties::builder();
    for (key, value) in headers.iter() {
        app_props = app_props.insert(key, SimpleValue::String(value.to_string()));
    }
    let application_properties = app_props.build();

    let mut properties = Properties::builder();
    if let Some(content_type) = message.content_type() {
        properties = properties.content_type(content_type.to_string());
    }
    if let Some(key) = message.key() {
        properties = properties.message_id(String::from_utf8_lossy(key).to_string());
    }
    let properties = properties.build();

    Message::builder()
        .properties(properties)
        .application_properties(application_properties)
        .body(Data::from(message.payload()))
        .build()
}

fn amqp_to_envelope(delivery: &Delivery<Data>, topic: &str) -> MessageEnvelope {
    let message = delivery.message();
    let mut headers = MessageHeaders::new();
    if let Some(props) = message.application_properties.as_ref() {
        for (key, value) in props.iter() {
            if let Some(text) = simple_value_to_string(value) {
                headers.set(key, text);
            }
        }
    }
    if !headers.contains(crate::CONTENT_TYPE_HEADER) {
        if let Some(ct) = message
            .properties
            .as_ref()
            .and_then(|p| p.content_type.as_ref())
        {
            headers.set(crate::CONTENT_TYPE_HEADER, ct.0.clone());
        }
    }
    strip_credential_header(&mut headers);
    let payload = delivery.body().0.as_ref().to_vec();
    let mut envelope = MessageEnvelope::from_parts(topic.to_string(), headers, payload);
    if let Some(id) = message
        .properties
        .as_ref()
        .and_then(|p| p.message_id.as_ref())
    {
        envelope.set_key(Some(message_id_to_string(id).into_bytes()));
    }
    envelope
}

fn simple_value_to_string(value: &SimpleValue) -> Option<String> {
    match value {
        SimpleValue::String(v) => Some(v.clone()),
        SimpleValue::Bool(v) => Some(v.to_string()),
        SimpleValue::Ubyte(v) => Some(v.to_string()),
        SimpleValue::Ushort(v) => Some(v.to_string()),
        SimpleValue::Uint(v) => Some(v.to_string()),
        SimpleValue::Ulong(v) => Some(v.to_string()),
        SimpleValue::Byte(v) => Some(v.to_string()),
        SimpleValue::Short(v) => Some(v.to_string()),
        SimpleValue::Int(v) => Some(v.to_string()),
        SimpleValue::Long(v) => Some(v.to_string()),
        SimpleValue::Float(v) => Some(v.to_string()),
        SimpleValue::Double(v) => Some(v.to_string()),
        _ => None,
    }
}

fn message_id_to_string(id: &MessageId) -> String {
    match id {
        MessageId::String(s) => s.clone(),
        MessageId::Ulong(v) => v.to_string(),
        MessageId::Uuid(v) => format!("{v:x}"),
        MessageId::Binary(v) => String::from_utf8_lossy(v.as_ref()).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::context::AUTHORIZATION_HEADER;

    #[test]
    fn envelope_to_message_maps_headers_content_type_and_key() {
        let mut envelope =
            MessageEnvelope::new("orders", vec![1u8, 2, 3]).with_key(b"order-7".to_vec());
        envelope
            .headers_mut()
            .set(AUTHORIZATION_HEADER, "Bearer nope");
        envelope.headers_mut().set("x-correlation-id", "c-1");
        envelope
            .headers_mut()
            .set(crate::CONTENT_TYPE_HEADER, "application/json");

        let message = envelope_to_amqp_message(&envelope);
        let props = message.application_properties.as_ref().unwrap();
        assert_eq!(
            props.get("x-correlation-id"),
            Some(&SimpleValue::String("c-1".into()))
        );
        assert!(props.get(AUTHORIZATION_HEADER).is_none());
        assert_eq!(
            message
                .properties
                .as_ref()
                .unwrap()
                .content_type
                .as_ref()
                .unwrap()
                .0,
            "application/json"
        );
        assert_eq!(
            message.properties.as_ref().unwrap().message_id,
            Some(MessageId::String("order-7".into()))
        );
        assert_eq!(message.body.0.as_ref(), &[1u8, 2, 3]);
    }

    #[test]
    fn simple_values_render_as_strings() {
        assert_eq!(
            simple_value_to_string(&SimpleValue::String("a".into())),
            Some("a".into())
        );
        assert_eq!(
            simple_value_to_string(&SimpleValue::Int(3)),
            Some("3".into())
        );
        assert_eq!(simple_value_to_string(&SimpleValue::Null), None);
    }

    #[test]
    fn message_ids_render() {
        assert_eq!(message_id_to_string(&MessageId::String("id".into())), "id");
        assert_eq!(message_id_to_string(&MessageId::Ulong(9)), "9");
    }

    #[test]
    fn config_validation_rejects_bad_settle_mode() {
        let cfg = AmqpConfig {
            settle_on_error: "drop".into(),
            ..AmqpConfig::default()
        };
        assert!(cfg.validate().is_err());
    }
}
