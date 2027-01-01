//! Broker adapters (ADR-0031). Each module is gated by its Cargo feature and
//! wraps a mature external client; none implements a broker protocol.

#[cfg(feature = "kafka")]
pub mod kafka;

#[cfg(feature = "rabbitmq")]
pub mod rabbitmq;

#[cfg(feature = "amqp")]
pub mod amqp;

#[cfg(feature = "pulsar")]
pub mod pulsar;

#[cfg(feature = "ibm-mq")]
pub mod ibm_mq;
