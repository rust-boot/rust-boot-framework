//! The transport SPI and shared consumer options (ADR-0031 §3, HLD-06 §3,
//! LLD-12 §3).

use std::sync::Arc;

use rust_boot_core::{async_trait, PropagationPolicy, RequestContext};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::delivery::{AcknowledgementMode, DeliveryHandler};
use crate::envelope::{MessageEnvelope, MessageError, MessageHandler};
use crate::propagate::{publish_from_current, publish_headers};
use crate::retry::{DeadLetterPolicy, RetryPolicy};

/// Broker/adapter capabilities. `#[non_exhaustive]` so new flags are additive.
///
/// Capabilities describe the adapter/broker *ceiling*, not a promise that every
/// configuration uses them: e.g. Kafka's `ordering` is per-partition, and Kafka's
/// `dead_letter` is `false` at broker level even though the adapter can implement a
/// producer-side dead-letter topic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MessagingCapabilities {
    /// Broker has a native consumer-group / shared-subscription concept.
    pub consumer_groups: bool,
    /// Producer can choose a partition/ordering key.
    pub partitioning: bool,
    /// Manual acknowledgement via `consume_with`/`Acknowledger` is supported.
    pub manual_ack: bool,
    /// Ordered delivery is guaranteed (Kafka: per partition only).
    pub ordering: bool,
    /// Broker has native DLQ support (Kafka reports `false`; adapter-side DLQ only).
    pub dead_letter: bool,
    /// Broker transactions are supported (not necessarily exposed in v1).
    pub transactions: bool,
    /// Client supports batched publish/consume.
    pub batching: bool,
}

impl MessagingCapabilities {
    /// All capabilities off (used by test doubles and fallback adapters).
    #[must_use]
    pub const fn none() -> Self {
        Self {
            consumer_groups: false,
            partitioning: false,
            manual_ack: false,
            ordering: false,
            dead_letter: false,
            transactions: false,
            batching: false,
        }
    }
}

/// Options governing acknowledgement, concurrency and failure handling for a
/// consumer subscription.
#[derive(Clone, Debug)]
pub struct ConsumeOptions {
    /// Automatic (default) or manual acknowledgement.
    pub acknowledgement: AcknowledgementMode,
    /// Concurrent handler invocations / consumer loops (default 1).
    pub concurrency: usize,
    /// Retry/backoff policy for automatic-mode handler failures.
    pub retry: RetryPolicy,
    /// Dead-letter destination for exhausted messages.
    pub dead_letter: DeadLetterPolicy,
}

impl Default for ConsumeOptions {
    fn default() -> Self {
        Self {
            acknowledgement: AcknowledgementMode::Automatic,
            concurrency: 1,
            retry: RetryPolicy::default(),
            dead_letter: DeadLetterPolicy::default(),
        }
    }
}

impl ConsumeOptions {
    /// Default options.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the acknowledgement mode.
    #[must_use]
    pub fn with_acknowledgement(mut self, mode: AcknowledgementMode) -> Self {
        self.acknowledgement = mode;
        self
    }

    /// Set concurrency (clamped to at least 1 by adapters).
    #[must_use]
    pub fn with_concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = concurrency;
        self
    }

    /// Set the retry policy.
    #[must_use]
    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// Set the dead-letter policy.
    #[must_use]
    pub fn with_dead_letter(mut self, dead_letter: DeadLetterPolicy) -> Self {
        self.dead_letter = dead_letter;
        self
    }
}

/// The provider SPI implemented by every broker adapter.
#[async_trait]
pub trait MessageTransport: Send + Sync {
    /// Broker label for diagnostics: `"kafka"`, `"rabbitmq"`, `"amqp"`,
    /// `"pulsar"`, `"ibm-mq"`.
    fn broker(&self) -> &'static str;

    /// Capabilities of this adapter/broker configuration.
    fn capabilities(&self) -> MessagingCapabilities;

    /// Propagation policy used by [`MessageTransportExt`] and consume context
    /// restoration.
    fn propagation_policy(&self) -> &PropagationPolicy;

    /// Publish one fully prepared envelope. The `Authorization` header is
    /// stripped before it reaches the broker; every other header is sent as given.
    /// Returns after the broker acknowledges the publish.
    async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError>;

    /// Start consuming `topic` and invoke `handler` per delivery in automatic
    /// acknowledgement mode (`Ok` → ack/commit, `Err` → retry/nack/DLQ).
    /// Returns a handle that stops the consumer loop on close.
    async fn consume(
        &self,
        topic: &str,
        handler: Arc<dyn MessageHandler>,
    ) -> Result<Subscription, MessageError>;

    /// Manual-acknowledgement variant; the handler receives a delivery handle
    /// and decides when to ack/nack/reject.
    async fn consume_with(
        &self,
        topic: &str,
        handler: Arc<dyn DeliveryHandler>,
        options: ConsumeOptions,
    ) -> Result<Subscription, MessageError>;

    /// Object-safe downcast for provider-specific extensions.
    fn as_any(&self) -> &dyn std::any::Any;
}

/// Wait until shutdown is requested or the subscription's sender is dropped.
#[allow(dead_code)] // used only by the async broker adapters
pub(crate) async fn wait_for_shutdown(mut rx: watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

/// Handle to a running consumer subscription.
///
/// Closing stops consumption, lets in-flight deliveries finish, and joins the
/// spawned consumer task(s). Dropping it also signals shutdown.
pub struct Subscription {
    broker: &'static str,
    shutdown_tx: Option<watch::Sender<bool>>,
    tasks: Vec<JoinHandle<()>>,
}

impl Subscription {
    /// Build a subscription over a shutdown channel and spawned tasks.
    #[allow(dead_code)] // used only by transport adapters
    pub(crate) fn new(
        broker: &'static str,
        shutdown_tx: watch::Sender<bool>,
        tasks: Vec<JoinHandle<()>>,
    ) -> Self {
        Self {
            broker,
            shutdown_tx: Some(shutdown_tx),
            tasks,
        }
    }

    /// Stops consuming, waits for the consumer task(s) to finish, and returns
    /// the first task failure if any.
    pub async fn close(mut self) -> Result<(), MessageError> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        let mut first_error = None;
        for task in self.tasks.drain(..) {
            if let Err(err) = task.await {
                if err.is_cancelled() {
                    continue;
                }
                if first_error.is_none() {
                    first_error = Some(MessageError::transport(
                        self.broker,
                        format!("consumer task failed: {err}"),
                    ));
                }
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
    }
}

/// Convenience publishing methods mirroring `LoopbackBus::emit*`.
#[async_trait]
pub trait MessageTransportExt: MessageTransport {
    /// Publish raw bytes, stamping the ambient context at publish time.
    async fn emit(
        &self,
        topic: &str,
        payload: impl Into<Vec<u8>> + Send,
    ) -> Result<(), MessageError>;

    /// Publish a JSON body (stamps `content-type: application/json`) with the
    /// ambient context.
    async fn emit_json(
        &self,
        topic: &str,
        body: &(impl serde::Serialize + Sync),
    ) -> Result<(), MessageError>;

    /// Publish raw bytes with an explicit context (or the ambient one when
    /// `None`).
    async fn emit_with(
        &self,
        topic: &str,
        payload: impl Into<Vec<u8>> + Send,
        context: Option<&RequestContext>,
    ) -> Result<(), MessageError>;
}

async fn send_stamped<T: MessageTransport + ?Sized>(
    transport: &T,
    mut message: MessageEnvelope,
    context: Option<&RequestContext>,
) -> Result<(), MessageError> {
    let stamped = match context {
        Some(ctx) => publish_headers(transport.propagation_policy(), ctx),
        None => publish_from_current(transport.propagation_policy()),
    };
    message.headers_mut().merge(&stamped);
    transport.send(&message).await
}

#[async_trait]
impl<T: MessageTransport + ?Sized> MessageTransportExt for T {
    async fn emit(
        &self,
        topic: &str,
        payload: impl Into<Vec<u8>> + Send,
    ) -> Result<(), MessageError> {
        self.emit_with(topic, payload, None).await
    }

    async fn emit_json(
        &self,
        topic: &str,
        body: &(impl serde::Serialize + Sync),
    ) -> Result<(), MessageError> {
        let message = MessageEnvelope::json(topic, body)?;
        send_stamped(self, message, None).await
    }

    async fn emit_with(
        &self,
        topic: &str,
        payload: impl Into<Vec<u8>> + Send,
        context: Option<&RequestContext>,
    ) -> Result<(), MessageError> {
        let message = MessageEnvelope::new(topic, payload);
        send_stamped(self, message, context).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consume_options_defaults() {
        let o = ConsumeOptions::default();
        assert_eq!(o.acknowledgement, AcknowledgementMode::Automatic);
        assert_eq!(o.concurrency, 1);
        assert_eq!(o.retry.max_attempts(), 1);
        assert!(!o.dead_letter.is_enabled());
    }

    #[test]
    fn capabilities_none_is_all_false() {
        let c = MessagingCapabilities::none();
        assert!(!c.consumer_groups);
        assert!(!c.manual_ack);
        assert_eq!(c, MessagingCapabilities::default());
    }

    struct RecordingTransport {
        policy: PropagationPolicy,
        sent: std::sync::Mutex<Vec<MessageEnvelope>>,
    }

    #[async_trait]
    impl MessageTransport for RecordingTransport {
        fn broker(&self) -> &'static str {
            "recording"
        }
        fn capabilities(&self) -> MessagingCapabilities {
            MessagingCapabilities::none()
        }
        fn propagation_policy(&self) -> &PropagationPolicy {
            &self.policy
        }
        async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
            self.sent.lock().unwrap().push(message.clone());
            Ok(())
        }
        async fn consume(
            &self,
            _topic: &str,
            _handler: Arc<dyn MessageHandler>,
        ) -> Result<Subscription, MessageError> {
            unimplemented!()
        }
        async fn consume_with(
            &self,
            _topic: &str,
            _handler: Arc<dyn DeliveryHandler>,
            _options: ConsumeOptions,
        ) -> Result<Subscription, MessageError> {
            unimplemented!()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[tokio::test]
    async fn ext_emit_helpers_stamp_context_and_content_type() {
        let transport = RecordingTransport {
            policy: PropagationPolicy::default(),
            sent: std::sync::Mutex::new(Vec::new()),
        };
        let ctx = RequestContext::builder().correlation_id("t-1").build();
        transport
            .emit_with("orders", b"raw".to_vec(), Some(&ctx))
            .await
            .unwrap();
        transport
            .emit_json("orders", &serde_json::json!({ "id": 1 }))
            .await
            .unwrap();
        transport.emit("orders", b"plain".to_vec()).await.unwrap();

        let sent = transport.sent.lock().unwrap();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0].headers().get("x-correlation-id"), Some("t-1"));
        assert_eq!(sent[1].content_type(), Some("application/json"));
        assert!(sent[2].headers().is_empty());
    }

    #[tokio::test]
    async fn dyn_transport_exposes_ext_methods() {
        let transport: Arc<dyn MessageTransport> = Arc::new(RecordingTransport {
            policy: PropagationPolicy::default(),
            sent: std::sync::Mutex::new(Vec::new()),
        });
        let ctx = RequestContext::builder().correlation_id("d-1").build();
        transport
            .emit_with("orders", b"raw".to_vec(), Some(&ctx))
            .await
            .unwrap();
    }
}
