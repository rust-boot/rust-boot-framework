//! Messaging configuration tree (ADR-0031, HLD-06 §6, LLD-12 §7).
//!
//! Broker sections are plain serde structs extracted with
//! `Config::extract_prefix` (not `#[config]`), so a config file can be strict
//! without requiring the config macro for this crate.

use std::collections::BTreeMap;
use std::time::Duration;

use rust_boot_core::SecretString;
use serde::Deserialize;

use crate::delivery::AcknowledgementMode;
use crate::envelope::MessageError;
use crate::provider::MessagingProvider;
use crate::retry::{DeadLetterPolicy, RetryPolicy};
use crate::transport::ConsumeOptions;

/// Build a `MessageError::Config` from a plain reason string, using figment's
/// message error so `MessageError::Config` remains the single config failure
/// variant.
pub(crate) fn config_error(reason: impl Into<String>) -> MessageError {
    MessageError::Config(rust_boot_core::ConfigError::from(figment::Error::from(
        reason.into(),
    )))
}

/// Default Kafka group id.
pub const DEFAULT_GROUP_ID: &str = "rust-boot-app";
/// Default Kafka client id.
pub const DEFAULT_CLIENT_ID: &str = "rust-boot-app";
/// Default RabbitMQ URI.
pub const DEFAULT_RABBITMQ_URI: &str = "amqp://guest:guest@localhost:5672/%2f";
/// Default AMQP 1.0 URL.
pub const DEFAULT_AMQP_URL: &str = "amqp://guest:guest@localhost:5672";
/// Default Pulsar service URL.
pub const DEFAULT_PULSAR_URL: &str = "pulsar://localhost:6650";
/// Default IBM MQ connection name.
pub const DEFAULT_IBM_MQ_CONNECTION: &str = "localhost(1414)";
/// Default IBM MQ channel.
pub const DEFAULT_IBM_MQ_CHANNEL: &str = "DEV.APP.SVRCONN";
/// Default IBM MQ queue manager.
pub const DEFAULT_IBM_MQ_QUEUE_MANAGER: &str = "QM1";

/// Shared consumer defaults (`messaging.consumer.*`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct ConsumerConfig {
    /// `automatic` (default) or `manual`.
    pub acknowledgement_mode: AcknowledgementMode,
    /// Concurrent handler invocations / consumer loops (default 1).
    pub concurrency: usize,
    /// Retry/backoff policy.
    pub retry: RetryConfig,
    /// Dead-letter topic/queue/address; `None` disables framework dead-lettering.
    pub dead_letter_destination: Option<String>,
    /// Attach `x-dead-letter-reason` to dead-lettered messages.
    pub include_reason_headers: bool,
}

impl Default for ConsumerConfig {
    fn default() -> Self {
        Self {
            acknowledgement_mode: AcknowledgementMode::Automatic,
            concurrency: 1,
            retry: RetryConfig::default(),
            dead_letter_destination: None,
            include_reason_headers: true,
        }
    }
}

impl ConsumerConfig {
    /// Convert to runtime [`ConsumeOptions`].
    #[must_use]
    pub fn to_consume_options(&self) -> ConsumeOptions {
        ConsumeOptions {
            acknowledgement: self.acknowledgement_mode,
            concurrency: self.concurrency.max(1),
            retry: self.retry.to_policy(),
            dead_letter: DeadLetterPolicy {
                destination: self.dead_letter_destination.clone(),
                include_reason_headers: self.include_reason_headers,
            },
        }
    }
}

/// `messaging.consumer.retry.*`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct RetryConfig {
    /// Total attempts per delivery, including the first.
    pub max_attempts: u32,
    /// Backoff before the second attempt, in milliseconds.
    pub initial_backoff_ms: u64,
    /// Exponential multiplier.
    pub multiplier: f64,
    /// Upper bound for the backoff, in milliseconds.
    pub max_backoff_ms: u64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        let d = RetryPolicy::default();
        Self {
            max_attempts: d.max_attempts,
            initial_backoff_ms: d.initial_backoff.as_millis() as u64,
            multiplier: d.multiplier,
            max_backoff_ms: d.max_backoff.as_millis() as u64,
        }
    }
}

impl RetryConfig {
    /// Convert to runtime [`RetryPolicy`].
    #[must_use]
    pub fn to_policy(&self) -> RetryPolicy {
        RetryPolicy {
            max_attempts: self.max_attempts,
            initial_backoff: Duration::from_millis(self.initial_backoff_ms),
            multiplier: self.multiplier,
            max_backoff: Duration::from_millis(self.max_backoff_ms),
        }
    }
}

/// Whole `messaging.*` section.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct MessagingConfig {
    /// Used by [`crate::transport_from_config`].
    pub provider: MessagingProvider,
    /// Shared consumer defaults.
    pub consumer: ConsumerConfig,
    /// `messaging.kafka.*`.
    pub kafka: KafkaConfig,
    /// `messaging.rabbitmq.*`.
    pub rabbitmq: RabbitMqConfig,
    /// `messaging.amqp.*`.
    pub amqp: AmqpConfig,
    /// `messaging.pulsar.*`.
    pub pulsar: PulsarConfig,
    /// `messaging.ibm-mq.*`.
    pub ibm_mq: IbmMqConfig,
}

/// `messaging.kafka.*` (Kafka and Confluent Cloud).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct KafkaConfig {
    /// Bootstrap servers, e.g. `["localhost:9092"]`.
    pub brokers: Vec<String>,
    /// Consumer group id.
    pub group_id: String,
    /// Client id.
    pub client_id: String,
    /// `plaintext` | `ssl` | `sasl_plaintext` | `sasl_ssl` (rdkafka accepts more).
    pub security_protocol: Option<String>,
    /// SASL mechanism, e.g. `PLAIN`.
    pub sasl_mechanism: Option<String>,
    /// SASL username.
    pub sasl_username: Option<String>,
    /// SASL password.
    pub sasl_password: Option<SecretString>,
    /// Path to the CA certificate file.
    pub ssl_ca_location: Option<String>,
    /// `earliest` | `latest` (or any librdkafka value).
    pub auto_offset_reset: String,
    /// Raw librdkafka properties not modelled above.
    pub extra: BTreeMap<String, String>,
    /// Optional Confluent Schema Registry settings (used with feature
    /// `kafka-schema-registry`).
    pub schema_registry: Option<SchemaRegistryConfig>,
}

impl Default for KafkaConfig {
    fn default() -> Self {
        Self {
            brokers: Vec::new(),
            group_id: DEFAULT_GROUP_ID.to_string(),
            client_id: DEFAULT_CLIENT_ID.to_string(),
            security_protocol: None,
            sasl_mechanism: None,
            sasl_username: None,
            sasl_password: None,
            ssl_ca_location: None,
            auto_offset_reset: "latest".to_string(),
            extra: BTreeMap::new(),
            schema_registry: None,
        }
    }
}

impl KafkaConfig {
    /// Validate the minimum needed to connect.
    pub fn validate(&self) -> Result<(), String> {
        if self.brokers.is_empty() {
            return Err("messaging.kafka.brokers must not be empty".to_string());
        }
        if self.group_id.trim().is_empty() {
            return Err("messaging.kafka.group-id must not be empty".to_string());
        }
        Ok(())
    }
}

/// `messaging.kafka.schema-registry.*` (Confluent Schema Registry, optional).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct SchemaRegistryConfig {
    /// Base URL, e.g. `http://localhost:8081`.
    pub url: String,
    /// Optional basic-auth username.
    pub username: Option<String>,
    /// Optional basic-auth password.
    pub password: Option<SecretString>,
    /// HTTP timeout in milliseconds.
    pub timeout_ms: u64,
}

impl Default for SchemaRegistryConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            username: None,
            password: None,
            timeout_ms: 30_000,
        }
    }
}

impl SchemaRegistryConfig {
    /// Validate the minimum needed to connect.
    pub fn validate(&self) -> Result<(), String> {
        if self.url.trim().is_empty() {
            return Err("messaging.kafka.schema-registry.url must not be empty".to_string());
        }
        Ok(())
    }
}

/// `messaging.rabbitmq.*` (AMQP 0-9-1 via `lapin`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct RabbitMqConfig {
    /// AMQP URI.
    pub uri: String,
    /// Exchange name; `""` is the default exchange.
    pub exchange: String,
    /// Exchange kind when declaring topology (`direct` | `topic` | `fanout` | `headers`).
    pub exchange_kind: String,
    /// Declare durable exchange/queue/binding when `declare-topology` is true.
    pub durable: bool,
    /// `basic_qos` prefetch count.
    pub prefetch_count: u16,
    /// Whether nack on handler error requeues the message.
    pub requeue_on_error: bool,
    /// Declare exchange/queue/binding at consume time (default off in production).
    pub declare_topology: bool,
}

impl Default for RabbitMqConfig {
    fn default() -> Self {
        Self {
            uri: DEFAULT_RABBITMQ_URI.to_string(),
            exchange: String::new(),
            exchange_kind: "direct".to_string(),
            durable: true,
            prefetch_count: 16,
            requeue_on_error: true,
            declare_topology: false,
        }
    }
}

impl RabbitMqConfig {
    /// Validate the minimum needed to connect.
    pub fn validate(&self) -> Result<(), String> {
        if self.uri.trim().is_empty() {
            return Err("messaging.rabbitmq.uri must not be empty".to_string());
        }
        Ok(())
    }
}

/// `messaging.amqp.*` (AMQP 1.0 via `fe2o3-amqp`; also used by ActiveMQ).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct AmqpConfig {
    /// AMQP 1.0 URL.
    pub url: String,
    /// Container id sent in the AMQP open frame.
    pub container_id: String,
    /// Prefix prepended to topic-derived target/source addresses.
    pub address_prefix: Option<String>,
    /// Prefix for generated link names.
    pub link_prefix: Option<String>,
    /// Receiver link credit.
    pub credit: u32,
    /// Settlement on handler error: `release` (default) or `reject`.
    pub settle_on_error: String,
}

impl Default for AmqpConfig {
    fn default() -> Self {
        Self {
            url: DEFAULT_AMQP_URL.to_string(),
            container_id: "rust-boot-app".to_string(),
            address_prefix: None,
            link_prefix: None,
            credit: 100,
            settle_on_error: "release".to_string(),
        }
    }
}

impl AmqpConfig {
    /// Validate the minimum needed to connect.
    pub fn validate(&self) -> Result<(), String> {
        if self.url.trim().is_empty() {
            return Err("messaging.amqp.url must not be empty".to_string());
        }
        if !matches!(self.settle_on_error.as_str(), "release" | "reject") {
            return Err("messaging.amqp.settle-on-error must be `release` or `reject`".to_string());
        }
        Ok(())
    }
}

/// Pulsar subscription type (`messaging.pulsar.subscription-type`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PulsarSubscriptionType {
    /// Only one consumer on the subscription.
    Exclusive,
    /// Multiple consumers share messages in round-robin.
    #[default]
    Shared,
    /// One active consumer with hot standbys.
    Failover,
    /// Partitioned ordering with per-key consumer affinity.
    KeyShared,
}

/// `messaging.pulsar.*`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct PulsarConfig {
    /// Pulsar service URL.
    pub service_url: String,
    /// Optional bearer token for Pulsar authentication.
    pub auth_token: Option<SecretString>,
    /// Subscription name.
    pub subscription: String,
    /// Subscription type.
    pub subscription_type: PulsarSubscriptionType,
    /// Optional consumer name.
    pub consumer_name: Option<String>,
}

impl Default for PulsarConfig {
    fn default() -> Self {
        Self {
            service_url: DEFAULT_PULSAR_URL.to_string(),
            auth_token: None,
            subscription: "rust-boot-subscription".to_string(),
            subscription_type: PulsarSubscriptionType::Shared,
            consumer_name: None,
        }
    }
}

impl PulsarConfig {
    /// Validate the minimum needed to connect.
    pub fn validate(&self) -> Result<(), String> {
        if self.service_url.trim().is_empty() {
            return Err("messaging.pulsar.service-url must not be empty".to_string());
        }
        if self.subscription.trim().is_empty() {
            return Err("messaging.pulsar.subscription must not be empty".to_string());
        }
        Ok(())
    }
}

/// IBM MQ destination kind (`messaging.ibm-mq.destination-type`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IbmMqDestinationType {
    /// `envelope.topic()` is an MQ queue name.
    #[default]
    Queue,
    /// `envelope.topic()` is an MQ topic name and consumption uses a subscription.
    Topic,
}

/// `messaging.ibm-mq.*`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct IbmMqConfig {
    /// `host(port)` connection name.
    pub connection_name: String,
    /// Server-connection channel.
    pub channel: String,
    /// Queue manager name.
    pub queue_manager: String,
    /// Optional user id.
    pub username: Option<String>,
    /// Optional password.
    pub password: Option<SecretString>,
    /// Queue or topic destination.
    pub destination_type: IbmMqDestinationType,
    /// `MQGET` wait interval in milliseconds.
    pub wait_ms: u64,
}

impl Default for IbmMqConfig {
    fn default() -> Self {
        Self {
            connection_name: DEFAULT_IBM_MQ_CONNECTION.to_string(),
            channel: DEFAULT_IBM_MQ_CHANNEL.to_string(),
            queue_manager: DEFAULT_IBM_MQ_QUEUE_MANAGER.to_string(),
            username: None,
            password: None,
            destination_type: IbmMqDestinationType::Queue,
            wait_ms: 5_000,
        }
    }
}

impl IbmMqConfig {
    /// Validate the minimum needed to connect.
    pub fn validate(&self) -> Result<(), String> {
        if self.connection_name.trim().is_empty() {
            return Err("messaging.ibm-mq.connection-name must not be empty".to_string());
        }
        if self.channel.trim().is_empty() {
            return Err("messaging.ibm-mq.channel must not be empty".to_string());
        }
        if self.queue_manager.trim().is_empty() {
            return Err("messaging.ibm-mq.queue-manager must not be empty".to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::Config;

    fn config_from_yaml(yaml: &str) -> Config {
        Config::builder()
            .no_files()
            .no_process_env()
            .no_process_args()
            .yaml_str(yaml)
            .build()
            .unwrap()
    }

    #[test]
    fn absent_sections_bind_defaults() {
        let cfg = config_from_yaml("other: true");
        let msg: MessagingConfig = cfg.extract_prefix("messaging").unwrap();
        assert_eq!(msg.provider, MessagingProvider::Kafka);
        assert_eq!(msg.kafka.group_id, DEFAULT_GROUP_ID);
        assert_eq!(msg.rabbitmq.prefetch_count, 16);
        assert_eq!(msg.pulsar.subscription_type, PulsarSubscriptionType::Shared);
        assert_eq!(msg.ibm_mq.destination_type, IbmMqDestinationType::Queue);
        assert_eq!(msg.consumer.to_consume_options().concurrency, 1);
    }

    #[test]
    fn kafka_section_parses_kebab_case_and_unknown_fields_are_rejected() {
        let cfg = config_from_yaml(
            r#"
messaging:
  provider: kafka
  kafka:
    brokers: ["localhost:9092"]
    group-id: orders
    security-protocol: sasl_ssl
    sasl-mechanism: PLAIN
    sasl-username: api-key
    sasl-password: secret
    auto-offset-reset: earliest
    extra:
      fetch.wait.max.ms: "500"
"#,
        );
        let msg: MessagingConfig = cfg.extract_prefix("messaging").unwrap();
        assert_eq!(msg.kafka.brokers, vec!["localhost:9092"]);
        assert_eq!(msg.kafka.group_id, "orders");
        assert_eq!(msg.kafka.security_protocol.as_deref(), Some("sasl_ssl"));
        assert_eq!(
            msg.kafka.extra.get("fetch.wait.max.ms").map(String::as_str),
            Some("500")
        );
        // SecretString redacts Debug output.
        let debug = format!("{:?}", msg.kafka.sasl_password);
        assert!(!debug.contains("secret"), "{debug}");

        let bad = config_from_yaml("messaging:\n  kafka:\n    bogus-key: 1\n");
        assert!(bad.extract_prefix::<MessagingConfig>("messaging").is_err());
    }

    #[test]
    fn consumer_defaults_become_consume_options() {
        let cfg = config_from_yaml(
            r#"
messaging:
  consumer:
    acknowledgement-mode: manual
    concurrency: 4
    retry:
      max-attempts: 3
      initial-backoff-ms: 50
      multiplier: 2.0
      max-backoff-ms: 500
    dead-letter-destination: orders-dlq
"#,
        );
        let msg: MessagingConfig = cfg.extract_prefix("messaging").unwrap();
        let opts = msg.consumer.to_consume_options();
        assert_eq!(opts.acknowledgement, AcknowledgementMode::Manual);
        assert_eq!(opts.concurrency, 4);
        assert_eq!(opts.retry.max_attempts(), 3);
        assert_eq!(opts.retry.delay_for_attempt(1), Duration::from_millis(50));
        assert_eq!(opts.dead_letter.destination.as_deref(), Some("orders-dlq"));
    }

    #[test]
    fn validation_reports_missing_required_values() {
        assert!(KafkaConfig::default().validate().is_err());
        let mut k = KafkaConfig::default();
        k.brokers.push("localhost:9092".into());
        assert!(k.validate().is_ok());

        let a = AmqpConfig {
            settle_on_error: "bogus".into(),
            ..AmqpConfig::default()
        };
        assert!(a.validate().is_err());
    }

    #[test]
    fn broker_sections_bind_independently() {
        let cfg = config_from_yaml(
            r#"
messaging:
  rabbitmq:
    uri: amqp://guest:guest@localhost:5672/%2f
    exchange: orders
    prefetch-count: 32
  pulsar:
    subscription-type: key-shared
    auth-token: token-value
  ibm-mq:
    queue-manager: QM2
    destination-type: topic
"#,
        );
        let rabbit: RabbitMqConfig = cfg.extract_prefix("messaging.rabbitmq").unwrap();
        assert_eq!(rabbit.exchange, "orders");
        assert_eq!(rabbit.prefetch_count, 32);
        let pulsar: PulsarConfig = cfg.extract_prefix("messaging.pulsar").unwrap();
        assert_eq!(pulsar.subscription_type, PulsarSubscriptionType::KeyShared);
        assert!(!format!("{:?}", pulsar.auth_token).contains("token-value"));
        let mq: IbmMqConfig = cfg.extract_prefix("messaging.ibm-mq").unwrap();
        assert_eq!(mq.queue_manager, "QM2");
        assert_eq!(mq.destination_type, IbmMqDestinationType::Topic);
    }
}
