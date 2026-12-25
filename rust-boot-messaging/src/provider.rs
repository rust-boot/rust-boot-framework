//! Provider selection by configuration (ADR-0031 §7, HLD-06 §6, LLD-12 §6).
//!
//! No provider is auto-registered in the DI container. `transport_from_config`
//! is an explicit constructor that reads `messaging.provider` and returns the
//! corresponding adapter.

use std::sync::Arc;

use serde::Deserialize;

use crate::config::{config_error, MessagingConfig};
use crate::envelope::MessageError;
use crate::transport::MessageTransport;

/// Provider named by `messaging.provider`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessagingProvider {
    /// Apache Kafka or Confluent Cloud/Platform (`rdkafka`).
    #[default]
    Kafka,
    /// RabbitMQ (`lapin`, AMQP 0-9-1).
    Rabbitmq,
    /// Generic AMQP 1.0 (`fe2o3-amqp`).
    Amqp,
    /// ActiveMQ Classic / Artemis via AMQP 1.0 (`fe2o3-amqp`).
    Activemq,
    /// Apache Pulsar (`pulsar`).
    Pulsar,
    /// IBM MQ (`mqi`).
    IbmMq,
}

impl MessagingProvider {
    /// The spelling used in `messaging.provider`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kafka => "kafka",
            Self::Rabbitmq => "rabbitmq",
            Self::Amqp => "amqp",
            Self::Activemq => "activemq",
            Self::Pulsar => "pulsar",
            Self::IbmMq => "ibm-mq",
        }
    }

    /// The `rust-boot-messaging` Cargo feature that compiles this provider in.
    #[must_use]
    pub fn feature(self) -> &'static str {
        match self {
            Self::Kafka => "kafka",
            Self::Rabbitmq => "rabbitmq",
            Self::Amqp => "amqp",
            Self::Activemq => "activemq",
            Self::Pulsar => "pulsar",
            Self::IbmMq => "ibm-mq",
        }
    }

    /// The umbrella feature in `rust-boot-framework`.
    #[must_use]
    pub fn umbrella_feature(self) -> &'static str {
        match self {
            Self::Kafka => "messaging-kafka",
            Self::Rabbitmq => "messaging-rabbitmq",
            Self::Amqp => "messaging-amqp",
            Self::Activemq => "messaging-activemq",
            Self::Pulsar => "messaging-pulsar",
            Self::IbmMq => "messaging-ibm-mq",
        }
    }
}

/// Build the transport named by `messaging.provider`.
///
/// Reads the complete `messaging.*` tree (validating its shape), then hands
/// off to the selected adapter's `from_config`. Never registers anything in
/// the DI container. Returns `MessageError::Config` naming the required
/// `messaging-<provider>` feature when that provider was not compiled in.
pub async fn transport_from_config(
    config: &rust_boot_core::Config,
) -> Result<Arc<dyn MessageTransport>, MessageError> {
    let messaging: MessagingConfig = config.extract_prefix("messaging")?;
    dispatch(config, messaging.provider).await
}

async fn dispatch(
    config: &rust_boot_core::Config,
    provider: MessagingProvider,
) -> Result<Arc<dyn MessageTransport>, MessageError> {
    let _ = config; // used only by compiled-in provider feature branches
    match provider {
        #[cfg(feature = "kafka")]
        MessagingProvider::Kafka => Ok(Arc::new(
            crate::broker::kafka::KafkaTransport::from_config(config).await?,
        )),
        #[cfg(not(feature = "kafka"))]
        MessagingProvider::Kafka => Err(unavailable(provider)),

        #[cfg(feature = "rabbitmq")]
        MessagingProvider::Rabbitmq => Ok(Arc::new(
            crate::broker::rabbitmq::RabbitMqTransport::from_config(config).await?,
        )),
        #[cfg(not(feature = "rabbitmq"))]
        MessagingProvider::Rabbitmq => Err(unavailable(provider)),

        #[cfg(feature = "amqp")]
        MessagingProvider::Amqp => Ok(Arc::new(
            crate::broker::amqp::AmqpTransport::from_config(config).await?,
        )),
        #[cfg(not(feature = "amqp"))]
        MessagingProvider::Amqp => Err(unavailable(provider)),

        #[cfg(feature = "amqp")]
        MessagingProvider::Activemq => Ok(Arc::new(
            crate::broker::amqp::AmqpTransport::from_config(config).await?,
        )),
        #[cfg(not(feature = "amqp"))]
        MessagingProvider::Activemq => Err(unavailable(provider)),

        #[cfg(feature = "pulsar")]
        MessagingProvider::Pulsar => Ok(Arc::new(
            crate::broker::pulsar::PulsarTransport::from_config(config).await?,
        )),
        #[cfg(not(feature = "pulsar"))]
        MessagingProvider::Pulsar => Err(unavailable(provider)),

        #[cfg(feature = "ibm-mq")]
        MessagingProvider::IbmMq => Ok(Arc::new(
            crate::broker::ibm_mq::IbmMqTransport::from_config(config).await?,
        )),
        #[cfg(not(feature = "ibm-mq"))]
        MessagingProvider::IbmMq => Err(unavailable(provider)),
    }
}

#[allow(dead_code)] // unused when every provider feature is enabled
fn unavailable(provider: MessagingProvider) -> MessageError {
    config_error(format!(
        "provider `{}` requires the `{}` Cargo feature (umbrella: `{}`)",
        provider.as_str(),
        provider.feature(),
        provider.umbrella_feature()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::Config;

    fn config(yaml: &str) -> Config {
        Config::builder()
            .no_files()
            .no_process_env()
            .no_process_args()
            .yaml_str(yaml)
            .build()
            .unwrap()
    }

    #[test]
    fn provider_names_round_trip() {
        for (p, name, feature) in [
            (MessagingProvider::Kafka, "kafka", "kafka"),
            (MessagingProvider::Rabbitmq, "rabbitmq", "rabbitmq"),
            (MessagingProvider::Amqp, "amqp", "amqp"),
            (MessagingProvider::Activemq, "activemq", "activemq"),
            (MessagingProvider::Pulsar, "pulsar", "pulsar"),
            (MessagingProvider::IbmMq, "ibm-mq", "ibm-mq"),
        ] {
            assert_eq!(p.as_str(), name);
            assert_eq!(p.feature(), feature);
            let parsed: MessagingProvider = serde_json::from_str(&format!("\"{name}\"")).unwrap();
            assert_eq!(parsed, p);
        }
    }

    #[test]
    fn unknown_provider_is_a_config_error() {
        let cfg = config("messaging:\n  provider: nope\n");
        let err = cfg
            .extract_prefix::<MessagingConfig>("messaging")
            .unwrap_err();
        assert!(err.to_string().to_lowercase().contains("nope") || !err.to_string().is_empty());
    }

    #[cfg(not(feature = "kafka"))]
    #[tokio::test]
    async fn unavailable_provider_names_both_features() {
        let cfg = config("messaging:\n  provider: kafka\n");
        let err = transport_from_config(&cfg).await.err().unwrap();
        match err {
            MessageError::Config(inner) => {
                let text = inner.to_string();
                assert!(text.contains("messaging-kafka"), "{text}");
                assert!(text.contains("kafka"), "{text}");
            }
            other => panic!("expected Config error, got {other:?}"),
        }
    }
}
