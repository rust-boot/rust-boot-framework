//! Delivery and acknowledgement model (ADR-0031, HLD-06 §3.3, LLD-12 §4).
//!
//! `MessageHandler` remains the automatic-acknowledgement contract. Manual
//! acknowledgement needs a broker delivery handle, so it is a separate path:
//! a [`DeliveryHandler`] receives a [`ReceivedMessage`] and calls
//! [`ReceivedMessage::ack`] / [`ReceivedMessage::nack`] / [`ReceivedMessage::reject`].

use std::future::Future;
use std::sync::Arc;

use rust_boot_core::async_trait;

use crate::envelope::{MessageEnvelope, MessageError};
use crate::propagate::strip_credential_header;

/// How an adapter settles a delivery.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AcknowledgementMode {
    /// `MessageHandler::Ok` acknowledges/commits; `Err` follows the retry/DLQ
    /// policy. This is the default.
    #[default]
    Automatic,
    /// The handler receives a [`ReceivedMessage`] and explicitly calls
    /// `ack` / `nack` / `reject`.
    Manual,
}

/// Broker-supplied metadata for one delivery.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeliveryMetadata {
    /// Broker message id, if the client exposes one.
    pub message_id: Option<String>,
    /// Kafka/Pulsar partition, if applicable.
    pub partition: Option<i32>,
    /// Kafka offset, if applicable.
    pub offset: Option<i64>,
    /// Whether the broker marked the delivery as redelivered.
    pub redelivered: bool,
}

/// Settle one broker delivery.
#[async_trait]
pub trait Acknowledger: Send + Sync {
    /// Acknowledge/commit the delivery.
    async fn ack(self: Arc<Self>) -> Result<(), MessageError>;

    /// Negative-acknowledge the delivery. `requeue` asks the broker to
    /// redeliver it (`basic_nack(requeue)`, `release`, MQ backout, …).
    async fn nack(self: Arc<Self>, requeue: bool) -> Result<(), MessageError>;

    /// Reject the delivery without requeueing (dead-letter/reject semantics).
    async fn reject(self: Arc<Self>) -> Result<(), MessageError>;
}

/// One delivery handed to a manual [`DeliveryHandler`].
pub struct ReceivedMessage {
    envelope: MessageEnvelope,
    metadata: DeliveryMetadata,
    acknowledger: Arc<dyn Acknowledger>,
}

impl ReceivedMessage {
    /// Build a delivery handle. Strips the `Authorization` header from the
    /// exposed envelope headers (ADR-0031 §6).
    pub fn new(
        mut envelope: MessageEnvelope,
        metadata: DeliveryMetadata,
        acknowledger: Arc<dyn Acknowledger>,
    ) -> Self {
        strip_credential_header(envelope.headers_mut());
        Self {
            envelope,
            metadata,
            acknowledger,
        }
    }

    /// The message, with credential headers stripped.
    #[must_use]
    pub fn envelope(&self) -> &MessageEnvelope {
        &self.envelope
    }

    /// Broker delivery metadata.
    #[must_use]
    pub fn metadata(&self) -> &DeliveryMetadata {
        &self.metadata
    }

    /// Consume the delivery and return its envelope (useful after settlement).
    #[must_use]
    pub fn into_envelope(self) -> MessageEnvelope {
        self.envelope
    }

    /// Acknowledge/commit this delivery.
    pub fn ack(&self) -> impl Future<Output = Result<(), MessageError>> + '_ {
        self.acknowledger.clone().ack()
    }

    /// Negative-acknowledge this delivery.
    pub fn nack(&self, requeue: bool) -> impl Future<Output = Result<(), MessageError>> + '_ {
        self.acknowledger.clone().nack(requeue)
    }

    /// Reject this delivery without requeueing.
    pub fn reject(&self) -> impl Future<Output = Result<(), MessageError>> + '_ {
        self.acknowledger.clone().reject()
    }
}

/// Consumer-side contract for manual acknowledgement (ADR-0031 §4).
#[async_trait]
pub trait DeliveryHandler: Send + Sync {
    /// Handle one delivery and settle it through the [`ReceivedMessage`] handle.
    async fn handle(&self, delivery: ReceivedMessage) -> Result<(), MessageError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MessageHeaders;
    use rust_boot_core::context::AUTHORIZATION_HEADER;

    struct RecordingAck {
        calls: std::sync::Mutex<Vec<&'static str>>,
    }

    #[async_trait]
    impl Acknowledger for RecordingAck {
        async fn ack(self: Arc<Self>) -> Result<(), MessageError> {
            self.calls.lock().unwrap().push("ack");
            Ok(())
        }
        async fn nack(self: Arc<Self>, requeue: bool) -> Result<(), MessageError> {
            self.calls
                .lock()
                .unwrap()
                .push(if requeue { "nack:requeue" } else { "nack:drop" });
            Ok(())
        }
        async fn reject(self: Arc<Self>) -> Result<(), MessageError> {
            self.calls.lock().unwrap().push("reject");
            Ok(())
        }
    }

    #[test]
    fn received_message_strips_authorization_and_metadata_is_readable() {
        let mut headers = MessageHeaders::new();
        headers.set(AUTHORIZATION_HEADER, "Bearer forged");
        headers.set("x-correlation-id", "c-1");
        let envelope = MessageEnvelope::from_parts("orders", headers, vec![1u8]);
        let ack = Arc::new(RecordingAck {
            calls: std::sync::Mutex::new(Vec::new()),
        });
        let meta = DeliveryMetadata {
            message_id: Some("m-1".into()),
            partition: Some(2),
            offset: Some(9),
            redelivered: true,
        };
        let delivery =
            ReceivedMessage::new(envelope, meta.clone(), ack.clone() as Arc<dyn Acknowledger>);
        assert!(!delivery.envelope().headers().contains(AUTHORIZATION_HEADER));
        assert_eq!(
            delivery.envelope().headers().get("x-correlation-id"),
            Some("c-1")
        );
        assert_eq!(delivery.metadata(), &meta);
    }

    #[tokio::test]
    async fn settlement_calls_are_forwarded() {
        let ack = Arc::new(RecordingAck {
            calls: std::sync::Mutex::new(Vec::new()),
        });
        let delivery = ReceivedMessage::new(
            MessageEnvelope::new("orders", vec![]),
            DeliveryMetadata::default(),
            ack.clone() as Arc<dyn Acknowledger>,
        );
        delivery.ack().await.unwrap();
        delivery.nack(true).await.unwrap();
        delivery.nack(false).await.unwrap();
        delivery.reject().await.unwrap();
        assert_eq!(
            *ack.calls.lock().unwrap(),
            vec!["ack", "nack:requeue", "nack:drop", "reject"]
        );
    }

    #[test]
    fn acknowledgement_mode_deserializes_kebab_case() {
        let auto: AcknowledgementMode = serde_json::from_str("\"automatic\"").unwrap();
        let manual: AcknowledgementMode = serde_json::from_str("\"manual\"").unwrap();
        assert_eq!(auto, AcknowledgementMode::Automatic);
        assert_eq!(manual, AcknowledgementMode::Manual);
    }
}
