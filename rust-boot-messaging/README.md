# rust-boot-messaging

[![crates.io](https://img.shields.io/crates/v/rust-boot-messaging.svg)](https://crates.io/crates/rust-boot-messaging)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-messaging)](https://docs.rs/rust-boot-messaging)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe denied (one documented dlopen2 allow)](https://img.shields.io/badge/unsafe-denied%20(one%20dlopen2%20allow)-yellow)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

The `ContextCarrier` binding for message headers, a common transport SPI, a dummy
in-process transport, and opt-in broker adapters for the
[rust-boot](https://github.com/rust-boot/rust-boot-framework#readme) framework.

## What it provides

**Default build (no brokers):** the broker-independent contract:

- `MessageHeaders` — the canonical-case header carrier implementing `ContextCarrier`.
- `MessageEnvelope`, `MessageHandler`, `MessageError` (with `Transport`, `Ack`, `Config`).
- `publish_headers` / `publish_from_current` and `consume_context` — propagation helpers.
- `LoopbackBus` — a dummy transport for in-process testing that delivers inline, in
  subscription order, restoring the captured context around each handler.
- `MessageTransport` / `MessageTransportExt` — the transport SPI and `emit*` helpers.
- `MessagingCapabilities`, `ConsumeOptions`, `Subscription`, `ReceivedMessage`,
  `DeliveryMetadata`, `Acknowledger`, `DeliveryHandler`, `AcknowledgementMode`.
- `RetryPolicy` / `DeadLetterPolicy` and `MessagingProvider` + `transport_from_config`.

**Opt-in broker adapters (feature-gated, ADR-0031):**

| Feature | Client | Broker |
|---|---|---|
| `kafka` | `rdkafka` | Apache Kafka |
| `confluent-kafka` (= `kafka`) | `rdkafka` | Confluent Cloud / Platform |
| `kafka-schema-registry` (= `kafka`) | `schema_registry_converter` | Confluent Schema Registry helper |
| `rabbitmq` | `lapin` | RabbitMQ (AMQP 0-9-1) |
| `amqp` | `fe2o3-amqp` | AMQP 1.0 broker |
| `activemq` (= `amqp`) | `fe2o3-amqp` | ActiveMQ Classic / Artemis (AMQP 1.0) |
| `pulsar` | `pulsar` | Apache Pulsar |
| `ibm-mq` | `mqi` + `dlopen2` | IBM MQ (queue destinations) |

No protocol is implemented here: adapters wrap the clients above and map
`MessageEnvelope`/`MessageHeaders` to broker records and back.
Broker-specific operations stay available on the concrete adapter types via
`MessageTransport::as_any()`.

### Security propagation rule

Events propagate **correlation id, W3C trace context, and explicitly whitelisted
attributes** — and **never** the incoming `Authorization` credential. The rule is enforced
structurally on both edges: `publish_headers` takes no credential argument and strips the
credential header whatever the policy whitelists; every adapter's `send` strips it again
before publishing; `consume_context` extracts through a no-credential carrier view and
adapters strip it from inbound headers, so a forged message cannot mint a
`SecurityContext` or expose a forged credential through `MessageEnvelope::headers()`.

## Install

```toml
[dependencies]
rust-boot-messaging = "0.4"
```

Enable a broker adapter by feature, e.g.:

```toml
[dependencies]
rust-boot-messaging = { version = "0.4", features = ["kafka"] }
```

Or through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["messaging", "messaging-kafka"] }
```

## Integration tests

Real-broker tests are opt-in (Docker required). Kafka, RabbitMQ, AMQP 1.0/ActiveMQ and
Pulsar are implemented; IBM MQ is pending.

```sh
# one provider
RUST_BOOT_MESSAGING_IT=1 cargo test -p rust-boot-messaging \
  --features integration-tests,kafka --test it_kafka -- --nocapture

# all implemented providers
RUST_BOOT_MESSAGING_IT=1 cargo test -p rust-boot-messaging \
  --features integration-tests,kafka,rabbitmq,amqp,pulsar --tests -- --nocapture
```

Without `RUST_BOOT_MESSAGING_IT=1` the tests return immediately. Optional env vars:
`RUST_BOOT_MESSAGING_IT_PROVIDERS=kafka,rabbitmq`,
`RUST_BOOT_MESSAGING_IT_KAFKA_PORT` (default `19092`), and
`RUST_BOOT_MESSAGING_IT_KAFKA_IMAGE` (default `apache/kafka:3.9.0`). Container images:
`apache/kafka:3.9.0`, `rabbitmq:4`, `apache/activemq-artemis:2.44.0`,
`apachepulsar/pulsar:4.0.5`.

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-messaging)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [High-level design: messaging](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/hld/06-messaging.md)
- [Low-level design: rust-boot-messaging](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/12-rust-boot-messaging.md)
- [High-level design: context propagation](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/hld/04-context-propagation.md)
- [Low-level design: rust-boot-observability (messaging carrier note)](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/08-rust-boot-observability.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
