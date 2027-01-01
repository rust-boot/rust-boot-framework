//! Shared delivery dispatch: context restoration, retry/backoff and DLQ
//! publication used by every broker adapter (ADR-0031 §4–§5).

use std::sync::Arc;

use rust_boot_core::{with_context, PropagationPolicy};

use crate::delivery::{DeliveryHandler, ReceivedMessage};
use crate::envelope::{MessageEnvelope, MessageError, MessageHandler};
use crate::propagate::consume_context;
use crate::retry::build_dead_letter_envelope;
use crate::transport::{ConsumeOptions, MessageTransport};

/// Restore `context` from `envelope` headers (if extraction succeeds) and run
/// one handler invocation inside it.
#[allow(dead_code)] // used only by transport adapters
async fn invoke_in_context<F, Fut>(
    policy: &PropagationPolicy,
    envelope: &MessageEnvelope,
    call: F,
) -> Result<(), MessageError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), MessageError>>,
{
    let restored = consume_context(policy, envelope.headers())
        .ok()
        .map(Arc::new);
    match restored {
        Some(ctx) => with_context(ctx, call()).await,
        None => call().await,
    }
}

/// Run an automatic-mode handler with the configured retry/backoff.
///
/// Returns the error of the final attempt when every attempt failed; the
/// caller then decides whether to dead-letter or reject the delivery.
#[allow(dead_code)] // used only by transport adapters and tests
pub(crate) async fn run_automatic_handler(
    policy: &PropagationPolicy,
    handler: &Arc<dyn MessageHandler>,
    envelope: &MessageEnvelope,
    options: &ConsumeOptions,
) -> Result<(), MessageError> {
    let attempts = options.retry.max_attempts();
    let mut last_error = None;

    for attempt in 1..=attempts {
        let result = invoke_in_context(policy, envelope, || handler.handle(envelope)).await;
        match result {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_error = Some(err);
                if attempt < attempts {
                    let delay = options.retry.delay_for_attempt(attempt);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
            }
        }
    }

    Err(last_error.unwrap_or_else(|| MessageError::Handler {
        topic: envelope.topic().to_string(),
        reason: "handler failed without an error".to_string(),
    }))
}

/// Run a manual-acknowledgement handler inside the restored context.
#[allow(dead_code)] // used only by transport adapters
pub(crate) async fn run_manual_handler(
    policy: &PropagationPolicy,
    handler: &Arc<dyn DeliveryHandler>,
    delivery: ReceivedMessage,
) -> Result<(), MessageError> {
    let envelope = delivery.envelope().clone();
    invoke_in_context(policy, &envelope, || handler.handle(delivery)).await
}

/// Publish `envelope` to the configured dead-letter destination, if any.
///
/// Returns `true` when a dead-letter message was published.
#[allow(dead_code)] // used only by the async broker adapters
pub(crate) async fn publish_dead_letter<T: MessageTransport + ?Sized>(
    transport: &T,
    options: &ConsumeOptions,
    envelope: &MessageEnvelope,
    attempts: u32,
    error: &MessageError,
) -> Result<bool, MessageError> {
    let Some(destination) = options.dead_letter.destination.as_deref() else {
        return Ok(false);
    };
    let dlq = build_dead_letter_envelope(
        envelope,
        destination,
        attempts,
        &error.to_string(),
        options.dead_letter.include_reason_headers,
    );
    transport.send(&dlq).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery::AcknowledgementMode;
    use crate::retry::{RetryPolicy, DEAD_LETTER_ATTEMPTS, DEAD_LETTER_ORIGINAL_TOPIC};
    use rust_boot_core::RequestContext;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct FlakyHandler {
        calls: AtomicU32,
        succeed_at: u32,
    }

    #[rust_boot_core::async_trait]
    impl MessageHandler for FlakyHandler {
        async fn handle(&self, _message: &MessageEnvelope) -> Result<(), MessageError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call >= self.succeed_at {
                Ok(())
            } else {
                Err(MessageError::Handler {
                    topic: "orders".into(),
                    reason: format!("attempt {call} failed"),
                })
            }
        }
    }

    fn options(max_attempts: u32) -> ConsumeOptions {
        ConsumeOptions {
            acknowledgement: AcknowledgementMode::Automatic,
            concurrency: 1,
            retry: RetryPolicy {
                max_attempts,
                initial_backoff: std::time::Duration::ZERO,
                multiplier: 1.0,
                max_backoff: std::time::Duration::ZERO,
            },
            dead_letter: Default::default(),
        }
    }

    #[tokio::test]
    async fn automatic_handler_retries_then_succeeds() {
        let handler = Arc::new(FlakyHandler {
            calls: AtomicU32::new(0),
            succeed_at: 3,
        });
        let envelope = MessageEnvelope::new("orders", vec![]);
        let result = run_automatic_handler(
            &PropagationPolicy::default(),
            &(handler.clone() as Arc<dyn MessageHandler>),
            &envelope,
            &options(3),
        )
        .await;
        assert!(result.is_ok());
        assert_eq!(handler.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn automatic_handler_returns_error_after_exhausting_attempts() {
        let handler = Arc::new(FlakyHandler {
            calls: AtomicU32::new(0),
            succeed_at: 10,
        });
        let envelope = MessageEnvelope::new("orders", vec![]);
        let result = run_automatic_handler(
            &PropagationPolicy::default(),
            &(handler.clone() as Arc<dyn MessageHandler>),
            &envelope,
            &options(2),
        )
        .await;
        assert!(matches!(result, Err(MessageError::Handler { .. })));
        assert_eq!(handler.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn handler_context_is_restored_from_headers() {
        let saw = Arc::new(std::sync::Mutex::new(None::<String>));
        struct Capture(Arc<std::sync::Mutex<Option<String>>>);
        #[rust_boot_core::async_trait]
        impl MessageHandler for Capture {
            async fn handle(&self, _m: &MessageEnvelope) -> Result<(), MessageError> {
                *self.0.lock().unwrap() =
                    RequestContext::current().map(|c| c.correlation_id().to_string());
                Ok(())
            }
        }
        let mut headers = crate::MessageHeaders::new();
        headers.set("x-correlation-id", "c-42");
        let envelope = MessageEnvelope::from_parts("orders", headers, vec![]);
        let handler: Arc<dyn MessageHandler> = Arc::new(Capture(saw.clone()));
        run_automatic_handler(
            &PropagationPolicy::default(),
            &handler,
            &envelope,
            &options(1),
        )
        .await
        .unwrap();
        assert_eq!(saw.lock().unwrap().as_deref(), Some("c-42"));
        assert!(RequestContext::current().is_none());
    }

    struct FakeTransport;

    #[rust_boot_core::async_trait]
    impl MessageTransport for FakeTransport {
        fn broker(&self) -> &'static str {
            "fake"
        }
        fn capabilities(&self) -> crate::MessagingCapabilities {
            crate::MessagingCapabilities::none()
        }
        fn propagation_policy(&self) -> &PropagationPolicy {
            static POLICY: std::sync::OnceLock<PropagationPolicy> = std::sync::OnceLock::new();
            POLICY.get_or_init(PropagationPolicy::default)
        }
        async fn send(&self, _message: &MessageEnvelope) -> Result<(), MessageError> {
            Ok(())
        }
        async fn consume(
            &self,
            _topic: &str,
            _handler: Arc<dyn MessageHandler>,
        ) -> Result<crate::Subscription, MessageError> {
            unimplemented!()
        }
        async fn consume_with(
            &self,
            _topic: &str,
            _handler: Arc<dyn DeliveryHandler>,
            _options: ConsumeOptions,
        ) -> Result<crate::Subscription, MessageError> {
            unimplemented!()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    struct RecordingTransport(std::sync::Mutex<Vec<MessageEnvelope>>);

    #[rust_boot_core::async_trait]
    impl MessageTransport for RecordingTransport {
        fn broker(&self) -> &'static str {
            "fake"
        }
        fn capabilities(&self) -> crate::MessagingCapabilities {
            crate::MessagingCapabilities::none()
        }
        fn propagation_policy(&self) -> &PropagationPolicy {
            FakeTransport.propagation_policy()
        }
        async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
            self.0.lock().unwrap().push(message.clone());
            Ok(())
        }
        async fn consume(
            &self,
            _topic: &str,
            _handler: Arc<dyn MessageHandler>,
        ) -> Result<crate::Subscription, MessageError> {
            unimplemented!()
        }
        async fn consume_with(
            &self,
            _topic: &str,
            _handler: Arc<dyn DeliveryHandler>,
            _options: ConsumeOptions,
        ) -> Result<crate::Subscription, MessageError> {
            unimplemented!()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[tokio::test]
    async fn dead_letter_is_published_to_the_configured_destination() {
        let transport = RecordingTransport(std::sync::Mutex::new(Vec::new()));
        let envelope = MessageEnvelope::new("orders", vec![1u8]);
        let mut opts = options(1);
        opts.dead_letter = crate::DeadLetterPolicy {
            destination: Some("orders-dlq".into()),
            include_reason_headers: true,
        };
        let err = MessageError::Handler {
            topic: "orders".into(),
            reason: "boom".into(),
        };
        let sent = publish_dead_letter(&transport, &opts, &envelope, 3, &err)
            .await
            .unwrap();
        assert!(sent);
        let published = transport.0.lock().unwrap();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].topic(), "orders-dlq");
        assert_eq!(
            published[0].headers().get(DEAD_LETTER_ORIGINAL_TOPIC),
            Some("orders")
        );
        assert_eq!(published[0].headers().get(DEAD_LETTER_ATTEMPTS), Some("3"));
    }

    #[tokio::test]
    async fn no_dead_letter_destination_publishes_nothing() {
        let transport = RecordingTransport(std::sync::Mutex::new(Vec::new()));
        let envelope = MessageEnvelope::new("orders", vec![]);
        let err = MessageError::Handler {
            topic: "orders".into(),
            reason: "boom".into(),
        };
        let sent = publish_dead_letter(&transport, &options(1), &envelope, 1, &err)
            .await
            .unwrap();
        assert!(!sent);
        assert!(transport.0.lock().unwrap().is_empty());
    }
}
