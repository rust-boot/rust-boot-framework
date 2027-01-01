# 0031. Messaging broker adapters in `rust-boot-messaging`

- **Status:** accepted (2026-12-25); implementation landed behind Cargo features,
  integration tests env-gated
- **Date:** 2026-12-25
- **Builds on:** ADR-0001 (auto-configuration is compile time; “starter” = feature
  group), ADR-0006 (request context & cross-boundary propagation), ADR-0008
  (`TypeId`-only DI), ADR-0012 (correlation source + propagation defaults),
  ADR-0014 (mandatory startup validation), ADR-0016 (`ContextCarrier` is
  HTTP-independent), ADR-0019 (trait-object DI seam), ADR-0028 (one boundary crate
  with Cargo-feature-selected providers), ADR-0030 (secret management boundary).
- **Implements:** [issue #29](https://github.com/rust-boot/rust-boot-framework/issues/29)
  — implement broker support in `rust-boot-messaging` for IBM MQ, Confluent Kafka,
  Apache Kafka, AMQP, Apache Pulsar, RabbitMQ and ActiveMQ.
- **Design detail:** `docs/hld/06-messaging.md`, `docs/lld/12-rust-boot-messaging.md`,
  and `rust-boot-messaging-implementation-plan.md`.

## Context

`rust-boot-messaging` currently ships only the broker-independent contract:
`MessageHeaders` (`ContextCarrier`), `MessageEnvelope`, `MessageHandler`,
`publish_headers` / `publish_from_current` / `consume_context`, and the dummy
`LoopbackBus`. The v1 notes in `rust-boot-messaging/src/lib.rs` and
`docs/lld/08-rust-boot-observability.md` §4 explicitly say that a real transport is
v2 and needs its own ADR. This is that ADR.

The issue scope lists seven brokers: IBM MQ, Confluent Kafka, Apache Kafka, AMQP,
Apache Pulsar, RabbitMQ and ActiveMQ. Writing seven protocol implementations in
this repository would be a huge, security-sensitive, permanently maintained surface.
The mature Rust ecosystem already provides the wire-level clients, but they differ
in maturity, feature coverage, build requirements and semantics (consumer groups,
partitioning, acknowledgement, ordering, dead-lettering are not uniform).

The decision to make now is therefore **architectural**: what belongs in
`rust-boot-messaging`, what is delegated to external crates, which external crates
are chosen, and what contract applications see.

### Verified facts about the external crates (checked 2026-12-25)

| Broker | Chosen crate | Version | License | Declared MSRV | Notes |
|---|---|---|---|---|---|
| Apache Kafka | `rdkafka` | 0.40.0 | MIT | 1.74 | Mature `librdkafka` wrapper (`FutureProducer`, `StreamConsumer`), SASL/TLS/compression, consumer groups, EOS. ~49.2M downloads. |
| Confluent Kafka | same `rdkafka` adapter; optional `schema_registry_converter` | 0.40.0 / 6.0.0 (exact pin) | MIT / MIT OR Apache-2.0 | 1.74 / 1.88 | Confluent Cloud is Kafka-protocol compatible (`sasl_ssl`/`PLAIN`). Schema Registry is an optional feature, not needed for raw bytes/JSON. |
| RabbitMQ | `lapin` | 4.13.1 | MIT | 1.91.0 | Standard async AMQP 0-9-1 client; auto-recovery, manual ack/nack, `FieldTable` headers. |
| AMQP | `fe2o3-amqp` | 0.18.4 | MIT/Apache-2.0 | 1.85.0 | Pure-Rust AMQP 1.0: `Connection`, `Session`, `Sender`, `Receiver`, `accept`/`reject`/`release`. |
| ActiveMQ | same `fe2o3-amqp` adapter | 0.18.4 | MIT/Apache-2.0 | 1.85.0 | ActiveMQ Classic and Artemis both speak AMQP 1.0. No maintained OpenWire Rust crate. |
| Apache Pulsar | `pulsar` | 6.9.1 | MIT OR Apache-2.0 | not declared | StreamNative-maintained pure-Rust client. Producer/consumer, properties, ack/nack, TLS, auth. Uses `prost-build` → requires `protoc` unless `protobuf-src` is enabled. |
| IBM MQ | `mqi` (+ `libmqm-sys` 0.11.0) | 0.4.1 | Apache-2.0 | 1.95 | Idiomatic wrapper over the IBM MQ MQI C libraries. Builds without MQ via `dlopen2`; the IBM MQ client library is required at runtime. Supports puts/gets, properties, subscriptions, syncpoint transactions. Not IBM-endorsed per its README. |

Alternatives considered and rejected as the primary adapter:

- **Kafka:** `rskafka` 0.6.0 (MSRV 1.85, pure Rust) lacks consumer groups, offset
  tracking and transactions; `confluent-kafka` 1.1.0 (Apache-2.0, published
  2026-12-02, ~9k downloads) is Confluent's new Rust client but young and currently
  lacks classic consumer groups and SCRAM/GSSAPI/OAUTHBEARER. `rdkafka` is the safer
  wrapper and covers both Kafka and Confluent Cloud.
- **RabbitMQ:** `amqprs` 2.1.5 (MIT, MSRV 1.71) is a valid pure-Rust AMQP 0-9-1
  alternative, but `lapin` has broader features and active use.
- **Pulsar:** `magnetar-driver` 2.4.1 (Apache-2.0, MSRV 1.98, 2026-12-17) is a
  newer pure-Rust alternative with Java-client parity and no `protoc` dependency;
  it is the fallback if `protoc`-free builds matter more. Use `pulsar` 6.9.1 first.
- **ActiveMQ:** `async-stomp` 0.7.0 and `stomp-agnostic` 0.11.0 are EUPL-1.2; the
  old `stomp` crate is from 2015. AMQP 1.0 is the supported path.
- **IBM MQ via AMQP:** IBM MQ can expose AMQP channels, but `mqi` is the concrete
  MQI wrapper that maps queue semantics and message properties directly.

All chosen crates have declared MSRVs below the workspace's `rust-version = "1.99"`
(`Cargo.toml`); Pulsar has no declared MSRV and is the one crate to verify
explicitly on 1.99.

### Constraints from this repository

1. `Config::load()` and `AppContext::build()` are synchronous, and
   `AutoConfigureFn = fn(&mut ContextBuilder, &Config) -> Result<(), ContextError>`
   is synchronous (`rust-boot-autoconfigure/src/lib.rs`). Broker connections are
   asynchronous, so they cannot be defaulted in an auto-configuration module without
   a lazy-connect design or an async lifecycle.
2. ADR-0028 (`rust-boot-cache`) and ADR-0030 (`rust-boot-secrets`) established the
   convention: one boundary crate, provider backends behind Cargo features, and the
   active provider selected by a configuration enum. No per-provider crates and no
   `-starter-` crates.
3. `rust-boot-messaging/src/lib.rs` uses `#![deny(unsafe_code)]`; adapter code is safe
   Rust except for the single `dlopen2` library-loading call required by `mqi`'s
   runtime `dlopen2` feature, which carries a localized `#[allow(unsafe_code)]` and a
   safety comment.
4. The existing public contract (`MessageEnvelope`, `MessageHeaders`,
   `MessageHandler`, `MessageError`, `LoopbackBus`, propagation helpers) is shipped
   and must not be renamed or broken.
5. The messaging security rule (HLD-04 §7) is structural: no `Authorization` header
   on published messages and no credential view on consumption, regardless of
   `context.propagation.*` configuration.
6. The workspace MSRV is 1.99 (`Cargo.toml`), driven by `secret-vault 3.4.0`.

## Decision

### 1. One boundary crate: no `rust-boot-messaging-core`, no per-provider crates

`rust-boot-messaging` remains the single boundary crate. Inside it:

```text
rust-boot-messaging/
  src/
    lib.rs          existing re-exports + feature-gated modules
    carrier.rs      existing MessageHeaders (unchanged)
    envelope.rs     existing MessageEnvelope, MessageHandler, MessageError
    propagate.rs    existing propagation helpers
    loopback.rs     existing LoopbackBus (unchanged)
    transport.rs    NEW MessageTransport, MessagingCapabilities, ConsumeOptions, Subscription
    delivery.rs     NEW ReceivedMessage, DeliveryMetadata, Acknowledger, AcknowledgementMode, DeliveryHandler
    retry.rs        NEW RetryPolicy, DeadLetterPolicy
    provider.rs     NEW MessagingProvider enum + transport_from_config(&Config)
    broker/
      mod.rs
      kafka.rs      feature = "kafka"       (Apache Kafka + Confluent Kafka)
      rabbitmq.rs   feature = "rabbitmq"    (AMQP 0-9-1 via lapin)
      amqp.rs       feature = "amqp"        (AMQP 1.0 via fe2o3-amqp; also ActiveMQ)
      pulsar.rs     feature = "pulsar"
      ibm_mq.rs     feature = "ibm-mq"
```

The SPI types (`MessageTransport`, `Acknowledger`, `MessagingCapabilities`) are
grouped so they could be split into a separate crate later without changing the
application-facing API. That split is not made now: for a solo-maintained framework
it would add versioning/publishing overhead without isolating the lockfile (Cargo
still records optional dependencies), and it would depart from ADR-0028/0030.

All broker dependencies are **optional** and off by default; the default build
stays byte-for-byte the existing v1 contract.

### 2. Wrapper-only: implement no messaging protocol

Every adapter only:

1. binds its config (`serde::Deserialize` + `Config::extract_prefix`, not `#[config]`);
2. constructs the external client, producer and/or consumer;
3. maps `MessageHeaders` ↔ broker headers/properties and passes payload bytes
   through unchanged;
4. reuses `publish_headers` / `publish_from_current` on publish and
   `consume_context` + `with_context` on consume;
5. acknowledges/commits on success and nacks/requeues/retries/dead-letters on
   failure;
6. maps client errors into `MessageError`.

No adapter implements a broker wire protocol, broker security handshake, or
client-side offset management of its own.

### 3. Common transport contract

`MessageTransport` is the provider SPI attached to the existing
`MessageEnvelope`/`MessageHandler` model:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MessagingCapabilities {
    pub consumer_groups: bool,
    pub partitioning: bool,
    pub manual_ack: bool,
    pub ordering: bool,
    pub dead_letter: bool,
    pub transactions: bool,
    pub batching: bool,
}

#[async_trait]
pub trait MessageTransport: Send + Sync {
    fn broker(&self) -> &'static str;
    fn capabilities(&self) -> MessagingCapabilities;

    async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError>;

    async fn consume(
        &self,
        topic: &str,
        handler: Arc<dyn MessageHandler>,
    ) -> Result<Subscription, MessageError>;

    async fn consume_with(
        &self,
        topic: &str,
        handler: Arc<dyn DeliveryHandler>,
        options: ConsumeOptions,
    ) -> Result<Subscription, MessageError>;

    /// Object-safe downcast for provider-specific extensions.
    fn as_any(&self) -> &dyn std::any::Any;
}
```

- `Subscription::close(self)` stops consumption, drains in-flight deliveries and
  closes cleanly.
- `MessageTransportExt` provides `emit`, `emit_json` and `emit_with`, stamping
  context exactly like `LoopbackBus::emit*`.
- Provider-specific operations stay on the public concrete adapter types
  (`KafkaTransport`, `RabbitMqTransport`, `AmqpTransport`, `PulsarTransport`,
  `IbmMqTransport`), reached via `as_any()`. This preserves Kafka partition
  targeting, consumer-group settings, Pulsar subscription types and similar
  vendor features instead of flattening them away.
- `MessageEnvelope` gains an optional broker `key: Option<Vec<u8>>` (partition key
  for Kafka/Pulsar) and `from_parts(topic, headers, payload)`; existing constructors
  and getters are unchanged.
- `MessageError` becomes `#[non_exhaustive]` and gains
  `Transport { broker, reason }`, `Ack { broker, reason }` and
  `Config(#[from] rust_boot_core::ConfigError)`.

### 4. Explicit automatic vs manual acknowledgement

`MessageHandler` stays as the automatic mode: handler `Ok` acknowledges/commits,
handler `Err` nacks/retries/dead-letters.

Manual acknowledgement is a separate path, because an acknowledgement is a broker
delivery operation, not data on `MessageEnvelope`:

```rust
pub enum AcknowledgementMode { Automatic, Manual }

pub struct DeliveryMetadata {
    pub message_id: Option<String>,
    pub partition: Option<i32>,
    pub offset: Option<i64>,
    pub redelivered: bool,
}

#[async_trait]
pub trait Acknowledger: Send + Sync {
    async fn ack(self: Arc<Self>) -> Result<(), MessageError>;
    async fn nack(self: Arc<Self>, requeue: bool) -> Result<(), MessageError>;
    async fn reject(self: Arc<Self>) -> Result<(), MessageError>;
}

pub struct ReceivedMessage { /* envelope, metadata, acknowledger */ }

#[async_trait]
pub trait DeliveryHandler: Send + Sync {
    async fn handle(&self, delivery: ReceivedMessage) -> Result<(), MessageError>;
}
```

Mapping: Kafka ack = commit offset; RabbitMQ = `basic_ack`/`basic_nack`;
AMQP 1.0 = `accept`/`release`/`reject`; Pulsar = `ack`/`nack`;
IBM MQ = syncpoint commit/backout.

### 5. Shared retry and dead-letter policy

`RetryPolicy { max_attempts, initial_backoff, multiplier, max_backoff }` and
`DeadLetterPolicy { destination, include_reason_headers }` live in
`rust-boot-messaging`; adapters supply the redelivery mechanism:

- handler `Ok` → acknowledge/commit;
- handler `Err` with attempts remaining → broker-appropriate redelivery/backoff;
- retries exhausted → publish to the configured dead-letter destination with
  `x-original-topic`, `x-delivery-attempts`, `x-dead-letter-reason`, or
  reject/drop when no destination is configured.

**At-least-once is the default and documented delivery guarantee.** Kafka has no
broker-managed DLQ/redelivery: its retry is in-place before offset commit and its
DLQ is producer-side. Framework DLQ policy must not be configured alongside a
broker-configured DLQ for RabbitMQ/AMQP/IBM MQ.

### 6. Preserve the security rule, including on `send`

The existing rule from HLD-04 §7 stays: a message carries correlation, trace and
whitelisted tenant attributes and **never** `Authorization`. In addition, because
`MessageEnvelope::headers_mut()` is public, every transport's `send` strips
`rust_boot_core::context::AUTHORIZATION_HEADER` before publishing (defence in
depth). On the inbound side `consume_context` already extracts through the
`NoCredential` view; adapters must also strip that key from headers visible to a
handler through `MessageEnvelope::headers()`.

### 7. Explicit provider selection; no auto-registration in v1

No broker is auto-registered by `rust-boot-autoconfigure`. `AutoConfigureFn` is
synchronous while broker connections are asynchronous, and an app that silently gets
a real or in-memory broker without an explicit choice would be a bug. Applications
construct transports in `main`/`builder_with`:

```rust
let kafka = KafkaTransport::from_config(&config).await?;
// or, config-driven:
let transport = transport_from_config(&config).await?;
```

`transport_from_config(&Config)` reads `messaging.provider`
(`MessagingProvider::{Kafka, Rabbitmq, Amqp, Activemq, Pulsar, IbmMq}`) and
returns `Arc<dyn MessageTransport>`, mirroring `CacheProvider`/`SecretProvider`.
When the selected provider's Cargo feature is not compiled in, it returns a
`MessageError::Config` naming the required `messaging-<provider>` feature (same
pattern as `rust-boot-autoconfigure/src/cache.rs`).

### 8. Feature taxonomy

In `rust-boot-messaging`:

```toml
[features]
kafka = ["dep:rdkafka"]
confluent-kafka = ["kafka"]
kafka-schema-registry = ["kafka", "dep:schema_registry_converter"]
amqp = ["dep:fe2o3-amqp"]
activemq = ["amqp"]
rabbitmq = ["dep:lapin"]
pulsar = ["dep:pulsar"]
ibm-mq = ["dep:mqi"]
```

In `rust-boot-framework`, keep `messaging = ["dep:rust-boot-messaging"]` and add
umbrella features `messaging-kafka`, `messaging-confluent-kafka`,
`messaging-kafka-schema-registry`, `messaging-amqp`, `messaging-activemq`,
`messaging-rabbitmq`, `messaging-pulsar`, `messaging-ibm-mq`, each forwarding to
the corresponding `rust-boot-messaging/*` feature.

`docs.rs` must **not** use `all-features = true` for `rust-boot-messaging`: native
`librdkafka`, `protoc` and IBM MQ client builds would make docs.rs builds fragile.
Use default features only or an explicit pure-Rust subset.

### 9. Broker-specific mappings

- **Kafka + Confluent:** `rdkafka` `FutureProducer`/`StreamConsumer`; config
  prefix `messaging.kafka`; `bootstrap.servers`, `group.id`, `client.id`,
  SASL/TLS fields, `auto.offset.reset`, `enable.auto.commit=false`, plus an
  `extra` map for raw librdkafka properties. Confluent Cloud uses the same struct
  with `security-protocol = "sasl_ssl"` and `sasl-mechanism = "PLAIN"`. Optional
  `kafka-schema-registry` feature wires `schema_registry_converter`.
- **RabbitMQ:** `lapin`, AMQP 0-9-1, config prefix `messaging.rabbitmq`; exchange
  + routing key (default exchange `""` with routing key = topic), `FieldTable`
  headers, manual ack with `prefetch`, configurable `requeue-on-error`, optional
  topology declaration.
- **AMQP 1.0 / ActiveMQ:** `fe2o3-amqp`, config prefix `messaging.amqp`; binary
  body, `application_properties`, `Receiver::accept`/`reject`/`release`.
  `activemq = ["amqp"]` alias; target address configurable. No OpenWire.
- **Apache Pulsar:** `pulsar`, config prefix `messaging.pulsar`; `Producer`/
  `Consumer`, `properties` headers, `partition_key` from `MessageEnvelope::key`,
  subscription name/type, `ack`/`nack`.
- **IBM MQ:** `mqi` with `dlopen2` (no default `link`), config prefix
  `messaging.ibm-mq`; all MQI calls run in `spawn_blocking` behind a dedicated
  connection-owning actor; properties for headers; syncpoint commit/backout; queue
  (default) or topic+subscription destination.

### 10. Observability and testing

- Each publish/delivery is wrapped in a `tracing` span with `messaging.system`,
  `messaging.destination`, `messaging.operation`, `messaging.message.id`, optional
  partition/offset, and `outcome` (`ok`/`error`/`dead_letter`), on top of the
  existing propagation headers.
- Unit tests cover config parsing, pure header/payload mapping, error mapping,
  security propagation (including the `send` strip), capabilities and retry/DLQ
  over an in-memory fake transport.
- A shared conformance suite runs against `LoopbackBus` and each Docker-backed
  adapter (env-gated with `RUST_BOOT_MESSAGING_IT=1`): round trip, headers,
  ack/no-redelivery, retry/DLQ, manual ack/nack/reject, `Subscription::close()` and
  capability consistency.

## Consequences

### Positive

- Applications get one transport vocabulary (`MessageEnvelope`, `MessageHandler`,
  `MessageTransport`, `Subscription`, `ConsumeOptions`) and can switch providers
  through Cargo features plus one config enum.
- Advanced broker features remain available through `capabilities()` and concrete
  adapter types, so the abstraction does not hide partitioning, consumer groups,
  acknowledgements or Pulsar subscription types.
- Mature external clients do the protocol work; this repository owns only mapping,
  lifecycle, propagation, security and configuration.
- The default build and all existing `LoopbackBus` users are unaffected.

### Negative / risks

- Native build requirements for `rdkafka` (`configure`/`make` by default, OpenSSL via
  `ssl-vendored`; `cmake-build` was dropped because cmake is not universally available),
  `pulsar` (`protoc` unless `protobuf-src`, which needs cmake) and `mqi` (IBM MQ client
  at runtime). CI needs a dedicated job for broker feature checks.
- `Cargo.lock` records all optional broker crates even when features are off;
  `cargo audit` scans them, and `pulsar` pulls `chrono` (joining the existing
  unmaintained warning).
- At-least-once delivery means handlers must be idempotent; transactions across a
  database and a broker are deliberately out of scope (use the transactional outbox
  pattern).
- `mqi` is synchronous and not IBM-endorsed; its threading marker must be respected
  by a dedicated connection-owning worker.
- Pulsar 6.9.1 has no declared MSRV; verify it on the 1.99 toolchain.

### Follow-ups (not part of the first pass)

- Confluent Schema Registry integration (`kafka-schema-registry`) and serializer
  conveniences beyond JSON/raw bytes.
- Broker auto-configuration through `rust-boot-autoconfigure` if async starter
  registration is introduced later.
- Actuator health indicator for broker connectivity.
- Batching, transactions and idempotent producer/consumer options beyond the
  capabilities flag.
- Integration tests for all five Docker images in CI (env-gated).

## Decisions resolved

1. **Pulsar client:** `pulsar` 6.9.1 first; keep `protobuf-src` optional and
   `magnetar-driver` 2.4.1 as the fallback if `protoc`-free builds become more
   important.
2. **Kafka TLS:** one `kafka` feature with `rdkafka` built with `ssl-vendored`
   (and `sasl`, `zstd`, `libz`, `tokio`); `rdkafka`'s default configure/make build is
   used instead of `cmake-build`, so cmake is not required for Kafka. Split
   `kafka`/`kafka-tls` only if build time becomes a real problem.
3. **Confluent Schema Registry:** optional `kafka-schema-registry` feature.
   `schema_registry_converter` is pinned to `=6.0.0` and enables `futures`, `avro`,
   `json` and `rustls_tls`. `6.1.0` pulls `jsonschema 0.63`, which requires
   `regex ^1.13.2`, conflicting with `valkey-glide`'s `glide-core` pin
   `regex =1.13.1`; `6.0.0` uses `jsonschema 0.59` and resolves cleanly alongside
   `valkey-glide`.
4. **Auto-configuration:** not in v1; explicit construction, with
   `transport_from_config(&config)` for config-driven selection.

## Implementation notes (2026-12-25)

- Shared contract implemented: `transport.rs`, `delivery.rs`, `retry.rs`,
  `provider.rs`, `config.rs`, `dispatch.rs`, and additive changes to `envelope.rs`;
  all broker adapters implemented behind their features:
  `broker::{kafka, rabbitmq, amqp, pulsar, ibm_mq}` and optional
  `schema_registry.rs`.
- `rust-boot-messaging --all-features` compiles and its unit tests pass (72 tests);
  default build keeps the 50-test contract suite.
- `rdkafka` uses its default configure/make build (`cmake-build` removed); `libz` is
  enabled.
- `mqi` enables `mqai` in addition to `dlopen2`/`mqc_9_3_0_0` because mqi 0.4.1's own
  `dlopen2` test module references `MqaiLibrary` without gating it on the `mqai`
  feature.
- IBM MQ v1 adapts **queue** destinations (`destination-type: queue`). Topic
  destinations require IBM MQ managed subscriptions and fail fast with a config error
  until implemented.
- Real-broker integration tests are env-gated (`RUST_BOOT_MESSAGING_IT=1`) and are not
  yet part of the default test run. `testcontainers` is a dev-dependency; the
  `integration-tests` feature plus provider features enable `tests/common` and
  `tests/it_{kafka,rabbitmq,amqp,pulsar}.rs`. Kafka, RabbitMQ, AMQP 1.0/ActiveMQ and
  Pulsar pass against their containers; IBM MQ integration is pending.
- The Pulsar crate's `telemetry` feature is intentionally not enabled: in
  `pulsar 6.9.1` its tracing wrappers overflowed the default 2 MiB Tokio worker stack
  in debug builds; the adapter uses `tokio-rustls-runtime-ring`, `compression` and
  `protobuf-src` only.
