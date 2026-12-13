//! The message shape: envelope, payload helpers, error, and the handler
//! contract a transport invokes per delivery.

use rust_boot_core::ContextError;

/// Header name carrying the payload media type. Same string as HTTP, on
/// purpose: a broker adapter maps it straight onto the equivalent property and
/// a JSON payload stays self-describing end to end.
pub const CONTENT_TYPE_HEADER: &str = "content-type";

/// Errors raised by the messaging seam.
#[derive(Debug, thiserror::Error)]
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
    /// needs it to decide between retry / dead-letter / drop — decisions that
    /// belong to a real broker adapter, not to this crate.
    #[error("handler for topic `{topic}` failed: {reason}")]
    Handler { topic: String, reason: String },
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
}

impl MessageEnvelope {
    /// A raw-bytes message (broker-shaped, no media type claimed).
    pub fn new(topic: impl Into<String>, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            topic: topic.into(),
            headers: crate::MessageHeaders::new(),
            payload: payload.into(),
        }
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
}
