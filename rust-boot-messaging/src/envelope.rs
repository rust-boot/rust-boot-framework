//! The message shape: envelope, payload helpers, error, and the handler
//! contract a transport invokes per delivery.

use rust_boot_core::ContextError;

/// Header name carrying the payload media type. Same string as HTTP, on
/// purpose: a broker adapter maps it straight onto the equivalent property and
/// a JSON payload stays self-describing end to end.
pub const CONTENT_TYPE_HEADER: &str = "content-type";

/// Errors raised by the messaging seam.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MessageError {
    /// Payload (de)serialisation failed.
    #[error("payload is not valid JSON: {0}")]
    Payload(#[from] serde_json::Error),

    /// Context extraction refused the headers. With the shipped defaults
    /// extraction is effectively infallible (a correlation id is minted), so
    /// this is a policy/configuration signal rather than a data one (ADR-0012).
    #[error("context extraction from message headers failed: {0}")]
    Context(#[from] ContextError),

    /// A handler reported failure. `topic` is included because a transport
    /// needs it to decide between retry / dead-letter / drop.
    #[error("handler for topic `{topic}` failed: {reason}")]
    Handler { topic: String, reason: String },

    /// A broker transport operation failed (connect, publish, receive, …).
    #[error("{broker} transport error: {reason}")]
    Transport {
        /// Broker label, e.g. `"kafka"` or `"rabbitmq"`.
        broker: &'static str,
        /// Adapter/client diagnostic.
        reason: String,
    },

    /// Acknowledging, rejecting or committing a delivery failed.
    #[error("{broker}: failed to settle delivery: {reason}")]
    Ack {
        /// Broker label, e.g. `"kafka"` or `"rabbitmq"`.
        broker: &'static str,
        /// Adapter/client diagnostic.
        reason: String,
    },

    /// Configuration is invalid or selected a provider that is not compiled in.
    #[error("messaging configuration error: {0}")]
    Config(#[from] rust_boot_core::ConfigError),
}

impl MessageError {
    /// Construct a transport error for `broker`.
    pub fn transport(broker: &'static str, reason: impl Into<String>) -> Self {
        Self::Transport {
            broker,
            reason: reason.into(),
        }
    }

    /// Construct an acknowledgement error for `broker`.
    pub fn ack(broker: &'static str, reason: impl Into<String>) -> Self {
        Self::Ack {
            broker,
            reason: reason.into(),
        }
    }
}

/// One message on its way to (or out of) a transport.
///
/// Deliberately transport-shaped rather than Kafka-shaped: `topic` is a string,
/// `payload` is bytes, `headers` is the canonical
/// [`MessageHeaders`](crate::MessageHeaders) carrier. A v2 adapter maps
/// `topic` onto a topic/subject/routing key and `headers` onto its header list
/// without touching anything else here.
#[derive(Clone, Debug)]
pub struct MessageEnvelope {
    topic: String,
    headers: crate::MessageHeaders,
    payload: Vec<u8>,
    key: Option<Vec<u8>>,
}

impl MessageEnvelope {
    /// A raw-bytes message (broker-shaped, no media type claimed).
    pub fn new(topic: impl Into<String>, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            topic: topic.into(),
            headers: crate::MessageHeaders::new(),
            payload: payload.into(),
            key: None,
        }
    }

    /// Reconstruct an inbound message from its parts without extra clones.
    pub fn from_parts(
        topic: impl Into<String>,
        headers: crate::MessageHeaders,
        payload: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            topic: topic.into(),
            headers,
            payload: payload.into(),
            key: None,
        }
    }

    /// Optional broker key (Kafka record key, Pulsar partition key, AMQP
    /// message-id/subject). Absent by default.
    #[must_use]
    pub fn key(&self) -> Option<&[u8]> {
        self.key.as_deref()
    }

    /// Attach a broker key (builder style).
    #[must_use]
    pub fn with_key(mut self, key: impl Into<Vec<u8>>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Set or clear the broker key in place.
    pub fn set_key(&mut self, key: Option<Vec<u8>>) {
        self.key = key;
    }

    /// A JSON message; stamps `content-type: application/json` so a consumer
    /// can decide how to decode without guessing.
    pub fn json(
        topic: impl Into<String>,
        body: &impl serde::Serialize,
    ) -> Result<Self, MessageError> {
        let payload = serde_json::to_vec(body)?;
        let mut me = Self::new(topic, payload);
        me.headers.set(CONTENT_TYPE_HEADER, "application/json");
        Ok(me)
    }

    /// Topic this message belongs to.
    #[must_use]
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// The propagation headers (read-only).
    #[must_use]
    pub fn headers(&self) -> &crate::MessageHeaders {
        &self.headers
    }

    /// Mutable headers — the publish-side seam: a producer stamps
    /// [`publish_headers`](crate::publish_headers) output here before handing
    /// the envelope to a transport.
    pub fn headers_mut(&mut self) -> &mut crate::MessageHeaders {
        &mut self.headers
    }

    /// Raw payload bytes.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Declared media type, if any.
    #[must_use]
    pub fn content_type(&self) -> Option<&str> {
        self.headers.get(CONTENT_TYPE_HEADER)
    }

    /// Decode the payload as JSON.
    pub fn payload_json<T: serde::de::DeserializeOwned>(&self) -> Result<T, MessageError> {
        Ok(serde_json::from_slice(&self.payload)?)
    }
}

/// Consumer-side contract: what a transport invokes per delivery.
///
/// Object-safe (`Arc<dyn MessageHandler>`), so handlers compose through the
/// existing DI seams — `ContextBuilder::register::<LoopbackBus>` plus either a
/// concrete `#[component]` or the ADR-0019 trait-object path. The context for
/// the delivery is *already installed* as the task-local scope by the transport
/// (see [`LoopbackBus`](crate::LoopbackBus)); a handler reads it with
/// `RequestContext::current()` exactly like a controller handler does.
#[rust_boot_core::async_trait]
pub trait MessageHandler: Send + Sync {
    /// Handle one delivery.
    async fn handle(&self, message: &MessageEnvelope) -> Result<(), MessageError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
    struct OrderPlaced {
        id: u64,
    }

    #[test]
    fn json_envelope_is_self_describing() {
        let e = MessageEnvelope::json("orders", &OrderPlaced { id: 7 }).unwrap();
        assert_eq!(e.content_type(), Some("application/json"));
        assert_eq!(
            e.payload_json::<OrderPlaced>().unwrap(),
            OrderPlaced { id: 7 }
        );
    }

    #[test]
    fn raw_envelope_claims_no_media_type() {
        let e = MessageEnvelope::new("blobs", vec![1, 2, 3]);
        assert_eq!(e.content_type(), None);
        assert_eq!(e.payload(), &[1, 2, 3]);
        assert_eq!(e.topic(), "blobs");
    }

    #[test]
    fn undecodable_payload_is_a_typed_error() {
        let e = MessageEnvelope::new("orders", b"not json".to_vec());
        let err = e.payload_json::<OrderPlaced>().unwrap_err();
        assert!(matches!(err, MessageError::Payload(_)), "{err:?}");
        assert!(err.to_string().contains("not valid JSON"), "{err}");
    }

    #[test]
    fn key_is_optional_and_builder_attaches_it() {
        let e = MessageEnvelope::new("orders", vec![1u8]);
        assert_eq!(e.key(), None);
        let e = e.with_key(b"order-7".to_vec());
        assert_eq!(e.key(), Some(&b"order-7"[..]));
    }

    #[test]
    fn from_parts_preserves_topic_headers_and_payload() {
        let mut headers = crate::MessageHeaders::new();
        headers.set("x-correlation-id", "c-1");
        let e = MessageEnvelope::from_parts("orders", headers, vec![1u8, 2, 3]);
        assert_eq!(e.topic(), "orders");
        assert_eq!(e.headers().get("x-correlation-id"), Some("c-1"));
        assert_eq!(e.payload(), &[1, 2, 3]);
        assert_eq!(e.key(), None);
    }
}
