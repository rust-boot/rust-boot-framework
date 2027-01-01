//! Kafka-backed downstream analytics for the sample app.
//!
//! Each Downstream A/B click publishes one JSON event carrying the authenticated
//! user id and the downstream URL to the configured Kafka topic. An in-process
//! consumer subscribed to the same topic logs `analytic event received` with the
//! event details.
//!
//! The publisher connects lazily on first publish, so building the application
//! context (including tests that never call a downstream) does not open a Kafka
//! client. The consumer is started by the process entry point in `main.rs`.

use std::sync::Arc;

use rust_boot_core::Config;
use rust_boot_messaging::{
    KafkaTransport, MessageEnvelope, MessageError, MessageHandler, MessageTransport, Subscription,
};

use crate::config::AnalyticsConfig;

/// Event payload published for every downstream call.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DownstreamAnalyticsEvent {
    /// Authenticated user id (`Principal::subject()`).
    pub user_id: String,
    /// Full downstream URL that was called.
    pub downstream_url: String,
}

/// Publishes [`DownstreamAnalyticsEvent`]s to Kafka.
pub struct AnalyticsPublisher {
    config: Config,
    topic: String,
    enabled: bool,
    transport: tokio::sync::OnceCell<Arc<KafkaTransport>>,
}

impl AnalyticsPublisher {
    /// Create a publisher from the merged configuration and `app.analytics.*`.
    #[must_use]
    pub fn new(config: Config, analytics: &AnalyticsConfig) -> Self {
        Self {
            config,
            topic: analytics.topic.clone(),
            enabled: analytics.enabled,
            transport: tokio::sync::OnceCell::new(),
        }
    }

    /// Kafka topic this publisher writes to.
    #[must_use]
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// Whether publishing is enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Publish one downstream analytics event.
    ///
    /// The first call constructs the Kafka transport from `messaging.*`; a
    /// failed construction leaves the cell empty so a later publish can retry.
    pub async fn publish(&self, user_id: &str, downstream_url: &str) -> Result<(), MessageError> {
        if !self.enabled {
            return Ok(());
        }
        let transport = self
            .transport
            .get_or_try_init(|| async {
                KafkaTransport::from_config(&self.config)
                    .await
                    .map(Arc::new)
            })
            .await?;

        let event = DownstreamAnalyticsEvent {
            user_id: user_id.to_owned(),
            downstream_url: downstream_url.to_owned(),
        };
        let mut envelope = MessageEnvelope::json(&self.topic, &event)?;
        if !user_id.is_empty() {
            envelope.set_key(Some(user_id.as_bytes().to_vec()));
        }
        transport.send(&envelope).await
    }
}

/// Consumer handler that prints every analytics event it receives.
pub struct DownstreamAnalyticsHandler;

#[rust_boot_core::async_trait]
impl MessageHandler for DownstreamAnalyticsHandler {
    async fn handle(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
        let event: DownstreamAnalyticsEvent = message.payload_json()?;
        tracing::info!(
            target: "sample_rust_boot::analytics",
            user_id = %event.user_id,
            downstream_url = %event.downstream_url,
            "analytic event received"
        );
        Ok(())
    }
}

/// Start the in-app Kafka consumer for analytics events.
///
/// Returns `Ok(None)` when `app.analytics.enabled` is false. The caller must keep
/// the returned [`Subscription`] alive for the life of the application; dropping
/// or closing it stops the consumer.
pub async fn start_consumer(config: &Config) -> Result<Option<Subscription>, MessageError> {
    let analytics: AnalyticsConfig = config.extract_prefix("app.analytics")?;
    if !analytics.enabled {
        tracing::info!("analytics disabled; Kafka consumer not started");
        return Ok(None);
    }
    let transport = KafkaTransport::from_config(config).await?;
    let subscription = transport
        .consume(&analytics.topic, Arc::new(DownstreamAnalyticsHandler))
        .await?;
    tracing::info!(
        topic = %analytics.topic,
        "analytics Kafka consumer subscribed"
    );
    Ok(Some(subscription))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::Config;

    fn isolated_config() -> Config {
        Config::builder()
            .no_files()
            .no_process_env()
            .no_process_args()
            .yaml_str("app:\n  analytics:\n    topic: \"events\"\n")
            .build()
            .expect("test config")
    }

    #[test]
    fn event_round_trips_through_json() {
        let event = DownstreamAnalyticsEvent {
            user_id: "user-demo".into(),
            downstream_url: "http://downstream-jwt:8081/api/messages".into(),
        };
        let json = serde_json::to_value(&event).unwrap();
        let back: DownstreamAnalyticsEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, event);
    }

    #[test]
    fn disabled_publisher_is_a_no_op() {
        let cfg = isolated_config();
        let analytics = AnalyticsConfig {
            enabled: false,
            topic: "events".into(),
        };
        let publisher = AnalyticsPublisher::new(cfg, &analytics);
        assert!(!publisher.is_enabled());
        assert_eq!(publisher.topic(), "events");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            publisher
                .publish("user-demo", "http://downstream/api/messages")
                .await
                .unwrap();
        });
    }

    #[tokio::test]
    async fn handler_accepts_a_json_envelope() {
        let event = DownstreamAnalyticsEvent {
            user_id: "user-admin".into(),
            downstream_url: "https://downstream-mtls:8443/api/messages".into(),
        };
        let envelope = MessageEnvelope::json("downstream-call-events", &event).unwrap();
        DownstreamAnalyticsHandler
            .handle(&envelope)
            .await
            .expect("handler accepts event");
    }

    #[tokio::test]
    async fn disabled_consumer_returns_none() {
        let cfg = Config::builder()
            .no_files()
            .no_process_env()
            .no_process_args()
            .yaml_str("app:\n  analytics:\n    enabled: false\n")
            .build()
            .unwrap();
        let subscription = start_consumer(&cfg)
            .await
            .expect("disabled is not an error");
        assert!(subscription.is_none());
    }
}
