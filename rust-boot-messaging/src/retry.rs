//! Shared retry and dead-letter policy (ADR-0031 §5, HLD-06 §7, LLD-12 §5).
//!
//! The policy lives here; each broker adapter supplies only its redelivery and
//! settlement mechanism.

use std::time::Duration;

use crate::envelope::MessageEnvelope;
use crate::propagate::strip_credential_header;

/// Header carrying the original destination on a dead-lettered message.
pub const DEAD_LETTER_ORIGINAL_TOPIC: &str = "x-original-topic";
/// Header carrying the number of delivery attempts before dead-lettering.
pub const DEAD_LETTER_ATTEMPTS: &str = "x-delivery-attempts";
/// Header carrying the last handler error, when `include_reason_headers` is on.
pub const DEAD_LETTER_REASON: &str = "x-dead-letter-reason";

/// Exponential-backoff retry policy for automatic-mode handlers.
#[derive(Clone, Debug)]
pub struct RetryPolicy {
    /// Total attempts per delivery (including the first). Values below 1 are
    /// treated as 1.
    pub max_attempts: u32,
    /// Delay before the second attempt.
    pub initial_backoff: Duration,
    /// Exponential multiplier applied per further attempt.
    pub multiplier: f64,
    /// Upper bound for the computed backoff.
    pub max_backoff: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 1,
            initial_backoff: Duration::from_millis(100),
            multiplier: 2.0,
            max_backoff: Duration::from_secs(30),
        }
    }
}

impl RetryPolicy {
    /// Total attempts, clamped to at least one.
    #[must_use]
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts.max(1)
    }

    /// Backoff to wait after `attempt` (1-based) failed and before the next
    /// attempt. Never panics on zero, negative or non-finite settings.
    #[must_use]
    pub fn delay_for_attempt(&self, attempt: u32) -> Duration {
        let initial = self.initial_backoff.as_secs_f64();
        let max = self.max_backoff.as_secs_f64().max(0.0);
        let multiplier = if self.multiplier.is_finite() && self.multiplier > 0.0 {
            self.multiplier
        } else {
            1.0
        };
        if initial <= 0.0 || max <= 0.0 {
            return Duration::ZERO;
        }
        let exponent = attempt.saturating_sub(1).min(1024) as i32;
        let secs = initial * multiplier.powi(exponent);
        let secs = if secs.is_finite() { secs.min(max) } else { max };
        Duration::from_secs_f64(secs.max(0.0))
    }
}

/// What to do with a message whose handler retries are exhausted.
#[derive(Clone, Debug)]
pub struct DeadLetterPolicy {
    /// Destination topic/queue/address. `None` means reject/drop according to
    /// the adapter's default settlement.
    pub destination: Option<String>,
    /// Attach `x-dead-letter-reason` with the last error string.
    pub include_reason_headers: bool,
}

impl Default for DeadLetterPolicy {
    fn default() -> Self {
        Self {
            destination: None,
            include_reason_headers: true,
        }
    }
}

impl DeadLetterPolicy {
    /// Whether a dead-letter destination is configured.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.destination.is_some()
    }
}

/// Build the dead-letter envelope for a message whose retries are exhausted.
///
/// The credential header is stripped (it should already be absent from inbound
/// headers) and the diagnostic headers are stamped.
pub(crate) fn build_dead_letter_envelope(
    original: &MessageEnvelope,
    destination: &str,
    attempts: u32,
    reason: &str,
    include_reason_headers: bool,
) -> MessageEnvelope {
    let mut headers = original.headers().clone();
    strip_credential_header(&mut headers);
    headers.set(DEAD_LETTER_ORIGINAL_TOPIC, original.topic().to_string());
    headers.set(DEAD_LETTER_ATTEMPTS, attempts.to_string());
    if include_reason_headers {
        headers.set(DEAD_LETTER_REASON, reason);
    } else {
        headers.remove(DEAD_LETTER_REASON);
    }
    let mut envelope =
        MessageEnvelope::from_parts(destination, headers, original.payload().to_vec());
    if let Some(key) = original.key() {
        envelope.set_key(Some(key.to_vec()));
    }
    envelope
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_one_attempt() {
        let p = RetryPolicy::default();
        assert_eq!(p.max_attempts(), 1);
        assert_eq!(p.delay_for_attempt(1), Duration::from_millis(100));
    }

    #[test]
    fn backoff_grows_exponentially_and_is_capped() {
        let p = RetryPolicy {
            max_attempts: 5,
            initial_backoff: Duration::from_millis(100),
            multiplier: 2.0,
            max_backoff: Duration::from_millis(350),
        };
        assert_eq!(p.delay_for_attempt(1), Duration::from_millis(100));
        assert_eq!(p.delay_for_attempt(2), Duration::from_millis(200));
        assert_eq!(p.delay_for_attempt(3), Duration::from_millis(350));
        assert_eq!(p.delay_for_attempt(4), Duration::from_millis(350));
    }

    #[test]
    fn backoff_never_panics_on_bad_settings() {
        let zero = RetryPolicy {
            max_attempts: 0,
            initial_backoff: Duration::ZERO,
            multiplier: f64::NAN,
            max_backoff: Duration::ZERO,
        };
        assert_eq!(zero.max_attempts(), 1);
        assert_eq!(zero.delay_for_attempt(1), Duration::ZERO);

        let huge = RetryPolicy {
            max_attempts: 1_000_000,
            initial_backoff: Duration::from_secs(1),
            multiplier: 2.0,
            max_backoff: Duration::from_secs(5),
        };
        assert_eq!(huge.delay_for_attempt(1_000_000), Duration::from_secs(5));
    }

    #[test]
    fn dead_letter_envelope_keeps_payload_and_key_and_stamps_headers() {
        let original =
            MessageEnvelope::new("orders", vec![1u8, 2, 3]).with_key(b"order-7".to_vec());
        let dlq = build_dead_letter_envelope(&original, "orders-dlq", 3, "boom", true);
        assert_eq!(dlq.topic(), "orders-dlq");
        assert_eq!(dlq.payload(), &[1, 2, 3]);
        assert_eq!(dlq.key(), Some(&b"order-7"[..]));
        assert_eq!(
            dlq.headers().get(DEAD_LETTER_ORIGINAL_TOPIC),
            Some("orders")
        );
        assert_eq!(dlq.headers().get(DEAD_LETTER_ATTEMPTS), Some("3"));
        assert_eq!(dlq.headers().get(DEAD_LETTER_REASON), Some("boom"));
    }

    #[test]
    fn reason_header_can_be_suppressed() {
        let original = MessageEnvelope::new("orders", vec![]);
        let dlq = build_dead_letter_envelope(&original, "orders-dlq", 2, "boom", false);
        assert!(!dlq.headers().contains(DEAD_LETTER_REASON));
        assert_eq!(dlq.headers().get(DEAD_LETTER_ATTEMPTS), Some("2"));
    }

    #[test]
    fn dead_letter_policy_defaults_to_reason_headers_on() {
        let p = DeadLetterPolicy::default();
        assert!(p.destination.is_none());
        assert!(!p.is_enabled());
        assert!(p.include_reason_headers);
    }
}
