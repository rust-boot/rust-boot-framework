//! The v1 dummy transport: an in-process, inline-delivering fan-out.
//!
//! This is the "no-op implementation" the increment-12 checklist asks for — it
//! exists so the *contract* (capture at publish, restore at consume, credentials
//! never) is executable rather than aspirational. It is **not** a broker: no
//! persistence, no partitions, no retries, no cross-process delivery, and no
//! autoconfigure module registers it (an app that gets an in-memory bus by
//! default has a bug, not a feature — ADR-0001).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use rust_boot_core::{with_context, PropagationPolicy, RequestContext};

use crate::envelope::{MessageEnvelope, MessageError, MessageHandler};
use crate::propagate::{consume_context, publish_from_current, publish_headers};

/// Subscription table: handlers per topic, in registration order.
type Subscribers = Arc<Mutex<BTreeMap<String, Vec<Arc<dyn MessageHandler>>>>>;

/// Handlers per topic, plus the policy used for both stamping and restoration.
///
/// One policy for both directions is a deliberate simplification of the dummy:
/// a real adapter will want producer and consumer configs apart, which is one of
/// the reasons the broker binding waits for its own ADR (LLD-08 §4).
#[derive(Clone)]
pub struct LoopbackBus {
    policy: Arc<PropagationPolicy>,
    subscribers: Subscribers,
}

impl Default for LoopbackBus {
    fn default() -> Self {
        Self::new()
    }
}

impl LoopbackBus {
    /// A bus with the ADR-0012 default policy.
    #[must_use]
    pub fn new() -> Self {
        Self::with_policy(PropagationPolicy::default())
    }

    /// A bus with an explicit policy (attribute whitelist, tracing,
    /// correlation source).
    #[must_use]
    pub fn with_policy(policy: PropagationPolicy) -> Self {
        Self {
            policy: Arc::new(policy),
            subscribers: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// The policy this bus propagates with.
    #[must_use]
    pub fn policy(&self) -> &PropagationPolicy {
        &self.policy
    }

    /// Bind a handler to a topic. Registration order is delivery order.
    pub fn subscribe(&self, topic: &str, handler: Arc<dyn MessageHandler>) {
        self.subscribers
            .lock()
            .expect("subscriber lock poisoned")
            .entry(topic.to_string())
            .or_default()
            .push(handler);
    }

    /// How many handlers a topic has. A publish that returns an empty vector
    /// had no listeners — reported rather than hidden.
    #[must_use]
    pub fn subscriber_count(&self, topic: &str) -> usize {
        self.subscribers
            .lock()
            .expect("subscriber lock poisoned")
            .get(topic)
            .map_or(0, Vec::len)
    }

    /// Topics with subscribers, sorted.
    #[must_use]
    pub fn topics(&self) -> Vec<String> {
        self.subscribers
            .lock()
            .expect("subscriber lock poisoned")
            .keys()
            .cloned()
            .collect()
    }

    /// Deliver a fully prepared envelope (the caller owns its headers).
    ///
    /// Returns one result per handler, in subscription order. Errors are *not*
    /// fail-fast: a transport must know every handler's outcome to decide
    /// per-consumer retry or dead-letter, and stopping at the first failure
    /// would hide that from the caller.
    pub async fn publish(&self, message: &MessageEnvelope) -> Vec<Result<(), MessageError>> {
        let handlers = self
            .subscribers
            .lock()
            .expect("subscriber lock poisoned")
            .get(message.topic())
            .cloned()
            .unwrap_or_default();
        if handlers.is_empty() {
            return Vec::new();
        }

        // The context is rebuilt from the stamped headers, then installed
        // around each handler — the task-local seam (ADR-0009) a broker
        // adapter reuses verbatim. `None` means extraction refused: delivering
        // without a context keeps that visible rather than inventing a
        // correlation id the producer never sent.
        let restored = consume_context(&self.policy, message.headers())
            .ok()
            .map(Arc::new);

        let mut results = Vec::with_capacity(handlers.len());
        for handler in handlers {
            results.push(match restored.clone() {
                Some(ctx) => with_context(ctx, handler.handle(message)).await,
                None => handler.handle(message).await,
            });
        }
        results
    }

    /// Publish raw bytes, stamping the **ambient** context at enqueue time
    /// (HLD-04 §7: capture when the message is produced, not when it lands).
    pub async fn emit(
        &self,
        topic: &str,
        payload: impl Into<Vec<u8>>,
    ) -> Vec<Result<(), MessageError>> {
        self.emit_with(topic, payload, RequestContext::current().as_deref())
            .await
    }

    /// Publish a JSON body (stamps `content-type`), capturing the ambient
    /// context.
    pub async fn emit_json(
        &self,
        topic: &str,
        body: &impl serde::Serialize,
    ) -> Vec<Result<(), MessageError>> {
        match MessageEnvelope::json(topic, body) {
            Ok(message) => {
                self.emit_envelope(message, RequestContext::current().as_deref())
                    .await
            }
            Err(err) => vec![Err(err)],
        }
    }

    /// Stamp `context` (or capture the ambient one when `None`) and deliver.
    /// The explicit form is for jobs that hold a context instead of running
    /// inside one.
    pub async fn emit_with(
        &self,
        topic: &str,
        payload: impl Into<Vec<u8>>,
        context: Option<&RequestContext>,
    ) -> Vec<Result<(), MessageError>> {
        let message = MessageEnvelope::new(topic, payload);
        self.emit_envelope(message, context).await
    }

    async fn emit_envelope(
        &self,
        mut message: MessageEnvelope,
        context: Option<&RequestContext>,
    ) -> Vec<Result<(), MessageError>> {
        let stamped = match context {
            Some(ctx) => publish_headers(&self.policy, ctx),
            None => publish_from_current(&self.policy),
        };
        message.headers_mut().merge(&stamped);
        self.publish(&message).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::{
        context::secret_string, AuthorizationPolicy, CorrelationPolicy, TracingPolicy,
    };

    /// A handler that records what the delivery scope actually contained.
    ///
    /// State is per-`Spy` (an `Arc<Mutex<Vec<_>>>` owned by the test), not
    /// process-global: unit tests in one binary run concurrently, and static
    /// sinks would interleave — the discipline this workspace already follows
    /// for recorder/subscriber globals, applied to fixtures.
    #[derive(Clone, Default)]
    struct Spy {
        seen: Arc<Mutex<Vec<Observation>>>,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Observation {
        correlation: String,
        had_credential: bool,
        payload_len: usize,
        content_type: Option<String>,
    }

    #[rust_boot_core::async_trait]
    impl MessageHandler for Spy {
        async fn handle(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
            let observation = match RequestContext::current() {
                Some(ctx) => Observation {
                    correlation: ctx.correlation_id().to_string(),
                    had_credential: ctx.security().authorization().is_some(),
                    payload_len: message.payload().len(),
                    content_type: message.content_type().map(str::to_string),
                },
                None => Observation {
                    correlation: "<none>".into(),
                    had_credential: false,
                    payload_len: message.payload().len(),
                    content_type: message.content_type().map(str::to_string),
                },
            };
            self.seen.lock().expect("lock").push(observation);
            Ok(())
        }
    }

    impl Spy {
        fn observations(&self) -> Vec<Observation> {
            self.seen.lock().expect("lock").clone()
        }
    }

    /// A handler that fails, to prove results are reported per handler.
    struct Failing;

    #[rust_boot_core::async_trait]
    impl MessageHandler for Failing {
        async fn handle(&self, _message: &MessageEnvelope) -> Result<(), MessageError> {
            Err(MessageError::Handler {
                topic: "boom".into(),
                reason: "nope".into(),
            })
        }
    }

    fn policy_with_tenant() -> PropagationPolicy {
        PropagationPolicy {
            headers: vec!["x-tenant-id".into()],
            // enabled on purpose: the bus must still not carry credentials
            authorization: AuthorizationPolicy {
                enabled: true,
                allowed_hosts: vec!["*".into()],
            },
            ..Default::default()
        }
    }

    /// W3C ids must be the right length (32/16 hex) or `traceparent` parsing
    /// refuses them — a discovery from the first run of these tests, which had
    /// used `"aaaa"`/`"bbbb"` and silently lost the trace link.
    const TRACE: &str = "0af7651916cd43dd8448eb211c80319c";
    const SPAN: &str = "b7ad6b7169203331";

    fn context(correlation: &str) -> RequestContext {
        RequestContext::builder()
            .correlation_id(correlation)
            .trace(TRACE, SPAN)
            .authorization(secret_string("Bearer must-not-travel"))
            .attribute("x-tenant-id", "acme")
            .build()
    }

    #[tokio::test]
    async fn round_trip_restores_context_without_credentials() {
        let bus = LoopbackBus::with_policy(policy_with_tenant());
        let spy = Arc::new(Spy::default());
        bus.subscribe("orders", Arc::clone(&spy) as Arc<dyn MessageHandler>);

        let results = bus
            .emit_with("orders", b"{}".to_vec(), Some(&context("loop-1")))
            .await;
        assert_eq!(results.len(), 1);
        assert!(results[0].is_ok());

        let seen = spy.observations();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0],
            Observation {
                correlation: "loop-1".into(),
                // D5 inbound rule: the producer held a bearer; the consumer
                // must not.
                had_credential: false,
                payload_len: 2,
                content_type: None,
            },
            "correlation survived the hop, credentials did not"
        );
    }

    #[tokio::test]
    async fn trace_context_and_whitelisted_attribute_survive() {
        let bus = LoopbackBus::with_policy(policy_with_tenant());
        let spy = Arc::new(Spy::default());
        bus.subscribe("traced", Arc::clone(&spy) as Arc<dyn MessageHandler>);
        bus.emit_with("traced", vec![], Some(&context("trace-1")))
            .await;
        // the consumer's restored context carries the W3C ids too, so a log
        // line inside the handler joins the same trace
        let ctx = RequestContext::current();
        assert!(ctx.is_none(), "no ambient scope outside the delivery");

        let headers = publish_headers(bus.policy(), &context("trace-1"));
        assert_eq!(
            headers.get("traceparent"),
            Some(format!("00-{TRACE}-{SPAN}-01").as_str())
        );
        assert_eq!(headers.get("x-tenant-id"), Some("acme"));
        let restored = consume_context(bus.policy(), &headers).unwrap();
        assert_eq!(restored.trace_id(), Some(TRACE));
        assert_eq!(restored.span_id(), Some(SPAN));
        assert_eq!(restored.attributes().get("x-tenant-id"), Some("acme"));
    }

    #[tokio::test]
    async fn ambient_capture_happens_at_publish_time() {
        let bus = LoopbackBus::with_policy(policy_with_tenant());
        let spy = Arc::new(Spy::default());
        bus.subscribe("ambient", Arc::clone(&spy) as Arc<dyn MessageHandler>);

        let ctx = Arc::new(context("ambient-7"));
        with_context(Arc::clone(&ctx), async {
            let r = bus.emit("ambient", b"x".to_vec()).await;
            assert_eq!(r.len(), 1);
        })
        .await;
        assert_eq!(
            spy.observations()[0].correlation,
            "ambient-7",
            "the ambient scope at enqueue time is what rides"
        );
    }

    #[tokio::test]
    async fn unscoped_publish_leaves_the_consumer_to_mint() {
        // A timer/startup job publishes with no ambient context: the bus must
        // not fabricate a correlation header. The consumer's extraction mints
        // one (ADR-0012), exactly as an inbound HTTP request without a header
        // gets a fresh id at the web edge.
        let bus = LoopbackBus::new();
        let spy = Arc::new(Spy::default());
        bus.subscribe("timer", Arc::clone(&spy) as Arc<dyn MessageHandler>);
        let results = bus.publish(&MessageEnvelope::new("timer", vec![])).await;
        assert_eq!(results.len(), 1);
        let seen = spy.observations()[0].clone();
        assert_eq!(seen.payload_len, 0);
        assert!(
            !seen.correlation.is_empty() && seen.correlation != "<none>",
            "minted by the consumer: {:?}",
            seen.correlation
        );
        assert_ne!(seen.correlation, "timer", "and not guessed from the topic");
    }

    #[tokio::test]
    async fn delivery_is_in_subscription_order_and_reports_every_handler() {
        let bus = LoopbackBus::new();
        let spy = Arc::new(Spy::default());
        bus.subscribe("fan", Arc::new(Failing) as Arc<dyn MessageHandler>);
        bus.subscribe("fan", Arc::clone(&spy) as Arc<dyn MessageHandler>);
        let results = bus.publish(&MessageEnvelope::new("fan", vec![])).await;
        assert_eq!(results.len(), 2, "no fail-fast: both outcomes reported");
        assert!(results[0].is_err(), "first handler's error surfaces");
        assert!(results[1].is_ok());
        assert_eq!(bus.subscriber_count("fan"), 2);
        assert_eq!(spy.observations().len(), 1, "second handler still ran");
    }

    #[tokio::test]
    async fn unsubscribed_topic_reports_zero_deliveries() {
        let bus = LoopbackBus::new();
        let results = bus
            .publish(&MessageEnvelope::new("nobody-listens", vec![]))
            .await;
        assert!(results.is_empty());
        assert_eq!(bus.subscriber_count("nobody-listens"), 0);
    }

    #[tokio::test]
    async fn emit_json_is_self_describing_on_the_consumer_side() {
        #[derive(serde::Serialize)]
        struct Body {
            n: u32,
        }
        #[derive(serde::Deserialize)]
        struct Read {
            n: u32,
        }

        // content-type + decode assertions need a typed handler, so this one
        // fails loudly if either regresses rather than weakening the spy.
        struct JsonCheck;
        #[rust_boot_core::async_trait]
        impl MessageHandler for JsonCheck {
            async fn handle(&self, m: &MessageEnvelope) -> Result<(), MessageError> {
                assert_eq!(m.content_type(), Some("application/json"));
                assert_eq!(m.payload_json::<Read>()?.n, 42);
                Ok(())
            }
        }

        let bus = LoopbackBus::new();
        bus.subscribe("json", Arc::new(JsonCheck) as Arc<dyn MessageHandler>);
        let results = bus.emit_json("json", &Body { n: 42 }).await;
        assert_eq!(results.len(), 1);
        assert!(results[0].is_ok(), "{:?}", results[0].as_ref().err());
        assert_eq!(bus.topics(), vec!["json".to_string()]);
    }

    #[tokio::test]
    async fn disabled_tracing_still_delivers_correlation() {
        // policy off ⇒ no traceparent, correlation intact (the same gate the
        // HTTP edges honour, because it is the same propagator)
        let bus = LoopbackBus::with_policy(PropagationPolicy {
            tracing: TracingPolicy { enabled: false },
            correlation: CorrelationPolicy::default(),
            ..Default::default()
        });
        let spy = Arc::new(Spy::default());
        bus.subscribe("nocor", Arc::clone(&spy) as Arc<dyn MessageHandler>);
        bus.emit_with("nocor", vec![], Some(&context("keep-me")))
            .await;
        assert_eq!(spy.observations()[0].correlation, "keep-me");
        let headers = publish_headers(bus.policy(), &context("keep-me"));
        assert!(!headers.contains("traceparent"));
    }
}
