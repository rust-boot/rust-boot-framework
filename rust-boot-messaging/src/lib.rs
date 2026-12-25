// The IBM MQ `dlopen2` runtime loader is the single unsafe call in this crate
// (see `broker::ibm_mq`); everything else is safe Rust.
#![deny(unsafe_code)]

//! `rust-boot-messaging` — the `ContextCarrier` binding for message headers,
//! a common transport SPI, and opt-in broker adapters (ADR-0031).
//!
//! **v1 boundary:** the base build ships the broker-independent contract: the
//! header carrier type, envelope/handler traits, propagation rules, and
//! [`LoopbackBus`] for in-process testing. Broker adapters are Cargo-feature-
//! gated modules implementing [`MessageTransport`]; the default build compiles
//! no broker client.
//!
//! ## Security propagation rule
//!
//! Events propagate **correlation id, W3C trace context, and explicitly
//! whitelisted attributes** — and **never** the incoming `Authorization`
//! credential.
//!
//! The rule is enforced *structurally* on both edges:
//!
//! - **outbound** — [`publish_headers`] takes no credential argument, core's
//!   inject path never writes `Authorization` (it lives in
//!   [`rust_boot_core::SecurityContext`], which is only read by explicit
//!   host-gated propagation in `rust-boot-http-client`), **and** the
//!   credential header name is stripped regardless of `policy.headers`.
//!   Every [`MessageTransport::send`] strips it again as defence in depth
//!   because [`MessageEnvelope::headers_mut`] is public.
//! - **inbound** — [`consume_context`] extracts through a no-credential carrier
//!   view, so a forged message cannot mint a [`rust_boot_core::SecurityContext`];
//!   adapters also strip the header before exposing it to handlers.
//!
//! ## The dummy transport
//!
//! [`LoopbackBus`] delivers inline, in subscription order, and restores the
//! captured context around each handler — the same capture-at-publish /
//! restore-at-consume shape a broker adapter implements, with no threads or
//! persistence. It is a test and documentation substrate rather than a
//! production broker.
//!
//! ```
//! use rust_boot_core::RequestContext;
//! use rust_boot_messaging::{consume_context, publish_headers};
//! use rust_boot_core::PropagationPolicy;
//!
//! let policy = PropagationPolicy::default();
//! let ctx = RequestContext::builder().correlation_id("order-1").build();
//!
//! let headers = publish_headers(&policy, &ctx);
//! assert_eq!(headers.get("x-correlation-id"), Some("order-1"));
//!
//! let restored = consume_context(&policy, &headers).unwrap();
//! assert_eq!(restored.correlation_id(), "order-1");
//! // even if a foreign producer injected one, a message cannot carry creds:
//! assert!(restored.security().authorization().is_none());
//! ```
//!
//! ## Broker adapters
//!
//! Opt-in features: `kafka` (Apache Kafka + Confluent), `rabbitmq` (AMQP
//! 0-9-1), `amqp` (AMQP 1.0), `activemq` (alias of `amqp`), `pulsar`,
//! `ibm-mq`, and `kafka-schema-registry`. Each adapter is a wrapper over a
//! mature Rust client and keeps vendor-specific functionality reachable through
//! its concrete type via [`MessageTransport::as_any`].

mod carrier;
mod config;
mod delivery;
mod dispatch;
mod envelope;
mod loopback;
mod propagate;
mod provider;
mod retry;
mod transport;

#[cfg(any(
    feature = "kafka",
    feature = "rabbitmq",
    feature = "amqp",
    feature = "pulsar",
    feature = "ibm-mq"
))]
pub mod broker;

#[cfg(feature = "kafka-schema-registry")]
pub mod schema_registry;

pub use carrier::MessageHeaders;
pub use config::{
    AmqpConfig, ConsumerConfig, IbmMqConfig, IbmMqDestinationType, KafkaConfig, MessagingConfig,
    PulsarConfig, PulsarSubscriptionType, RabbitMqConfig, RetryConfig, SchemaRegistryConfig,
};
pub use delivery::{
    AcknowledgementMode, Acknowledger, DeliveryHandler, DeliveryMetadata, ReceivedMessage,
};
pub use envelope::{MessageEnvelope, MessageError, MessageHandler, CONTENT_TYPE_HEADER};
pub use loopback::LoopbackBus;
pub use propagate::{consume_context, publish_from_current, publish_headers};
pub use provider::{transport_from_config, MessagingProvider};
pub use retry::{
    DeadLetterPolicy, RetryPolicy, DEAD_LETTER_ATTEMPTS, DEAD_LETTER_ORIGINAL_TOPIC,
    DEAD_LETTER_REASON,
};
pub use transport::{
    ConsumeOptions, MessageTransport, MessageTransportExt, MessagingCapabilities, Subscription,
};

// Feature-gated concrete adapter types, so applications can name them for
// provider-specific extensions.
#[cfg(feature = "amqp")]
pub use broker::amqp::AmqpTransport;
#[cfg(feature = "ibm-mq")]
pub use broker::ibm_mq::IbmMqTransport;
#[cfg(feature = "kafka")]
pub use broker::kafka::KafkaTransport;
#[cfg(feature = "pulsar")]
pub use broker::pulsar::PulsarTransport;
#[cfg(feature = "rabbitmq")]
pub use broker::rabbitmq::RabbitMqTransport;

/// Re-export so a handler implementation can reach the attribute without
/// depending on `rust-boot-core` directly.
pub use rust_boot_core::async_trait;
