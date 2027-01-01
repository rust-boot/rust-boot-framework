# rust-boot-messaging broker implementation plan

Temporary planning document for issue
[#29 — implement rust-boot-messaging](https://github.com/rust-boot/rust-boot-framework/issues/29).

## Issue scope

Support the following brokers in `rust-boot-messaging`:

- IBM MQ
- Confluent Kafka
- Apache Kafka
- AMQP
- Apache Pulsar
- RabbitMQ
- ActiveMQ

The crate currently ships the contract only: `MessageHeaders`, `MessageEnvelope`,
`MessageHandler`, the propagation helpers, and `LoopbackBus`. The v1 notes in
`rust-boot-messaging/src/lib.rs` and `docs/lld/08-rust-boot-observability.md` §4
state that a real transport is v2 and ADR-gated, so this work also needs a new ADR.

## Crates.io research (checked 2026-12-25)

Recommended adapters:

| Issue item | Recommended crate | Version | License | Declared MSRV | Last release | Notes |
|---|---|---|---|---|---|---|
| Apache Kafka | [`rdkafka`](https://crates.io/crates/rdkafka) | 0.40.0 | MIT | 1.74 | 2026-11-21 | Mature `librdkafka` wrapper (`FutureProducer`, `StreamConsumer`), SASL/TLS/compression, consumer groups, EOS. ~49.2M downloads. |
| Confluent Kafka | same `rdkafka` adapter; optional Schema Registry via [`schema_registry_converter`](https://crates.io/crates/schema_registry_converter) | 0.40.0 / 6.0.0 (exact pin) | MIT / MIT OR Apache-2.0 | 1.74 / 1.88 | 2026-11-21 / published 6.0.0 | Confluent Cloud is Kafka-protocol compatible (SASL_SSL/PLAIN). Schema Registry is an extra feature, not needed for raw bytes/JSON. |
| RabbitMQ | [`lapin`](https://crates.io/crates/lapin) | 4.13.1 | MIT | 1.91.0 | 2026-12-24 | Standard async AMQP 0-9-1 client; auto-recovery, manual ack/nack, `FieldTable` headers. ~15.6M downloads. |
| AMQP | [`fe2o3-amqp`](https://crates.io/crates/fe2o3-amqp) | 0.18.4 | MIT/Apache-2.0 | 1.85.0 | 2026-10-21 | Pure-Rust AMQP 1.0 implementation: `Connection`, `Session`, `Sender`, `Receiver`, `accept`/`reject`/`release`. ~5.1M downloads. |
| ActiveMQ | same `fe2o3-amqp` adapter | 0.18.4 | MIT/Apache-2.0 | 1.85.0 | 2026-10-21 | ActiveMQ Classic and Artemis both speak AMQP 1.0. There is no maintained OpenWire Rust crate. |
| Apache Pulsar | [`pulsar`](https://crates.io/crates/pulsar) | 6.9.1 | MIT OR Apache-2.0 | not declared | 2026-10-15 | StreamNative-maintained pure-Rust client, 3.18M downloads. Producer/consumer, properties, ack/nack, TLS, auth. Build uses `prost-build` → requires `protoc` unless the `protobuf-src` feature is enabled. |
| IBM MQ | [`mqi`](https://crates.io/crates/mqi) (+ `libmqm-sys` 0.11.0) | 0.4.1 | Apache-2.0 | 1.95 | 2026-10-31 | Idiomatic wrapper over the IBM MQ MQI C libraries. Requires the IBM MQ client installed at build time (`link` feature, default) or runtime (`dlopen2` feature). Not IBM-endorsed per its README. Supports puts/gets, properties, subscriptions, syncpoint transactions. |

Alternatives considered and not chosen as the primary adapter:

- **Kafka:** [`rskafka`](https://crates.io/crates/rskafka) 0.6.0 (MIT OR Apache-2.0, MSRV 1.85, pure Rust, 2.35M downloads) explicitly lacks consumer groups, offset tracking, and transactions; [`confluent-kafka`](https://crates.io/crates/confluent-kafka) 1.1.0 (Apache-2.0, published 2026-12-02, ~9k downloads) is Confluent's new Rust client but young and currently lacks classic consumer groups and SCRAM/GSSAPI/OAUTHBEARER. `rdkafka` is the safer wrapper.
- **RabbitMQ:** [`amqprs`](https://crates.io/crates/amqprs) 2.1.5 (MIT, MSRV 1.71, 1.05M downloads) is a valid pure-Rust AMQP 0-9-1 alternative, but `lapin` has broader features and active use.
- **Pulsar:** [`magnetar-driver`](https://crates.io/crates/magnetar-driver) 2.4.1 (Apache-2.0, MSRV 1.98, 2026-12-17, 258k downloads) is a newer pure-Rust alternative with Java-client parity and no `protoc` dependency. Recommend `pulsar` 6.9.1 first; `magnetar-driver` is the fallback if `protoc`-free builds matter more.
- **ActiveMQ:** [`async-stomp`](https://crates.io/crates/async-stomp) 0.7.0 and [`stomp-agnostic`](https://crates.io/crates/stomp-agnostic) 0.11.0 are EUPL-1.2; the old `stomp` crate is from 2015. Use AMQP 1.0 instead.
- **IBM MQ via AMQP:** IBM MQ can expose AMQP channels, but `mqi` is the concrete MQI wrapper that maps queue semantics and message properties directly.

All chosen crates have declared MSRVs below the workspace's `rust-version = "1.99"`.

## Recommended architecture

Keep `rust-boot-messaging` as a thin wrapper crate. Do not implement any broker
protocol. Each adapter only does:

1. Config binding (`serde::Deserialize` + `Config::extract_prefix`, not `#[config]`).
2. Client/producer/consumer construction.
3. `MessageHeaders` ↔ broker headers/properties mapping and payload bytes passthrough.
4. Reuse existing propagation: `publish_headers` / `publish_from_current` on publish, `consume_context` + `with_context` on consume.
5. Ack/commit on success; nack/requeue/retry on failure.
6. Error mapping into `MessageError`.

### Proposed file layout

```
rust-boot-messaging/
  Cargo.toml
  src/
    lib.rs              # existing re-exports + new feature-gated modules
    carrier.rs         # existing MessageHeaders (unchanged)
    envelope.rs        # existing envelope/handler/error (+ new variants)
    propagate.rs       # existing publish/consume helpers (+ maybe stamp helper)
    loopback.rs        # existing LoopbackBus (unchanged)
    transport.rs       # NEW MessageTransport, capabilities, ConsumeOptions, Subscription
    delivery.rs        # NEW ReceivedMessage, DeliveryMetadata, Acknowledger, AcknowledgementMode
    retry.rs           # NEW RetryPolicy, DeadLetterPolicy
    provider.rs        # NEW MessagingProvider enum + transport_from_config(&Config)
    config.rs          # NEW MessagingConfig + broker/consumer serde structs
    dispatch.rs        # NEW shared context restore, retry loop, DLQ publish
    schema_registry.rs # NEW (feature kafka-schema-registry) Confluent SrSettings helper
    broker/
      mod.rs
      kafka.rs        # feature = "kafka"  (Apache Kafka + Confluent Kafka)
      rabbitmq.rs     # feature = "rabbitmq" (AMQP 0-9-1 via lapin)
      amqp.rs          # feature = "amqp" (AMQP 1.0 via fe2o3-amqp; also ActiveMQ)
      pulsar.rs       # feature = "pulsar"
      ibm_mq.rs       # feature = "ibm-mq"
```

All adapter modules stay inside `rust-boot-messaging`; features keep the default
build identical to today. `rust-boot-messaging/src/lib.rs` currently has
`#![forbid(unsafe_code)]`, and none of the adapter code will use `unsafe` —
calling safe APIs in dependencies is unaffected by the lint.

There is deliberately **no** `rust-boot-messaging-core` crate and no per-provider
crate. ADR-0028 (`rust-boot-cache`) and ADR-0030 (`rust-boot-secrets`) already
established the repository rule: one boundary crate, with provider SDKs behind
Cargo features, and provider selection by a config enum. Cargo features keep
unused broker dependencies out of the build, so separate provider crates would
add release/versioning overhead without isolating the lockfile. If the SPI
surface ever needs to be published independently for third-party providers, the
`MessageTransport` / `Acknowledger` / `MessagingCapabilities` types are grouped
so they can be split later without changing the application-facing API.
`MessageEnvelope`, `MessageHeaders`, `MessageHandler` and the propagation helpers
stay where they are; no second `Message` type is introduced.

### Common transport contract (`src/transport.rs`)

```rust
/// Broker/adapter capabilities. `#[non_exhaustive]` so new flags are additive.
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
    /// Broker label for diagnostics: "kafka", "rabbitmq", "amqp", "pulsar", "ibm-mq".
    fn broker(&self) -> &'static str;

    /// Capabilities of this adapter/broker configuration.
    fn capabilities(&self) -> MessagingCapabilities;

    /// Publish one fully prepared envelope. The `Authorization` header is
    /// stripped before it reaches the broker; every other header is sent as given.
    /// Returns after the broker acknowledges the publish.
    async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError>;

    /// Start consuming `topic` and invoke `handler` per delivery in automatic
    /// acknowledgement mode (`Ok` → ack/commit, `Err` → retry/nack/DLQ).
    /// Returns a handle that stops the consumer loop on close.
    async fn consume(
        &self,
        topic: &str,
        handler: Arc<dyn MessageHandler>,
    ) -> Result<Subscription, MessageError>;

    /// Manual-acknowledgement variant; the handler receives a delivery handle
    /// and decides when to ack/nack/reject.
    async fn consume_with(
        &self,
        topic: &str,
        handler: Arc<dyn DeliveryHandler>,
        options: ConsumeOptions,
    ) -> Result<Subscription, MessageError>;

    /// Object-safe downcast for provider-specific extensions (see below).
    fn as_any(&self) -> &dyn std::any::Any;
}

#[derive(Clone, Debug)]
pub struct ConsumeOptions {
    pub acknowledgement: AcknowledgementMode, // default: Automatic
    pub concurrency: usize,                  // default: 1
    pub retry: RetryPolicy,
    pub dead_letter: DeadLetterPolicy,
}

pub struct Subscription {
    // joins the spawned consumer task; signals shutdown on close()
}

impl Subscription {
    /// Stops consuming, drains in-flight deliveries, then acks/closes cleanly.
    pub async fn close(self) -> Result<(), MessageError>;
}
```

Capabilities describe the adapter/broker *ceiling*, not a promise that every
configuration uses them: e.g. Kafka's `ordering` is per-partition, and Kafka's
`dead_letter` is `false` at broker level even though the adapter can implement a
producer-side dead-letter topic.

#### Acknowledgement and delivery metadata (`src/delivery.rs`)

`MessageHandler` already exists and stays as the automatic-ack contract. Manual
acknowledgement needs a broker delivery handle, so it is a separate path rather
than a change to `MessageEnvelope`:

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AcknowledgementMode {
    #[default]
    Automatic,
    Manual,
}

#[derive(Clone, Debug, Default)]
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

pub struct ReceivedMessage {
    envelope: MessageEnvelope,
    metadata: DeliveryMetadata,
    acknowledger: Arc<dyn Acknowledger>,
}

impl ReceivedMessage {
    pub fn envelope(&self) -> &MessageEnvelope { &self.envelope }
    pub fn metadata(&self) -> &DeliveryMetadata { &self.metadata }
    pub fn ack(&self) -> impl std::future::Future<Output = Result<(), MessageError>> + '_ { /* ... */ }
    pub fn nack(&self, requeue: bool) -> impl std::future::Future<Output = Result<(), MessageError>> + '_ { /* ... */ }
    pub fn reject(&self) -> impl std::future::Future<Output = Result<(), MessageError>> + '_ { /* ... */ }
}

#[async_trait]
pub trait DeliveryHandler: Send + Sync {
    async fn handle(&self, delivery: ReceivedMessage) -> Result<(), MessageError>;
}
```

Adapter-specific implementations: Kafka ack = commit message offset; RabbitMQ
ack = `basic_ack`; AMQP 1.0 = `Receiver::accept`; Pulsar = `consumer.ack`;
IBM MQ = `Syncpoint::commit`. `nack(requeue)` maps to `basic_nack(requeue)`,
`receiver.release`, `consumer.nack`, or MQ backout/rollback.

#### Retry and dead-letter policy (`src/retry.rs`)

The policy lives in the shared layer; each adapter only supplies its redelivery
mechanism:

```rust
#[derive(Clone, Debug)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub initial_backoff: std::time::Duration,
    pub multiplier: f64,
    pub max_backoff: std::time::Duration,
}

#[derive(Clone, Debug, Default)]
pub struct DeadLetterPolicy {
    pub destination: Option<String>,
    pub include_reason_headers: bool,
}
```

Loop semantics:

- handler `Ok` → broker ack/commit;
- handler `Err` with attempts remaining → provider-appropriate redelivery
  (RabbitMQ `basic_nack(requeue=true)`, Pulsar `nack()`, Kafka no offset commit
  + seek/backoff or retry topic, IBM MQ backout/rollback);
- retries exhausted → publish to `DeadLetterPolicy::destination` with
  `x-original-topic`, `x-delivery-attempts`, `x-dead-letter-reason` headers,
  or reject/drop when no destination is configured.

At-least-once delivery is the default and must be documented. Kafka has no
broker-managed DLQ/redelivery, so its DLQ is producer-side and its retry is
in-place before offset commit. Broker-configured DLQs for RabbitMQ/AMQP/IBM MQ
must not be configured at the same time as the framework DLQ policy.

#### Provider-specific extensions

Vendor-specific functionality stays on the concrete adapter types, reachable
through `as_any()`:

```rust
let kafka = transport
    .as_any()
    .downcast_ref::<KafkaTransport>()
    .ok_or_else(|| MessageError::Config(/* wrong provider */))?;

kafka.send_to_partition("orders", 3, &envelope).await?;
```

Concrete adapter structs are public: `KafkaTransport` can expose partition
targeting and `send_to_partition`; `PulsarTransport` exposes subscription types;
`RabbitMqTransport` exposes exchange/routing-key publishing. The common
`MessageTransport` trait stays object-safe and free of generic methods, and none
of these vendor features are forced onto other brokers.

#### Observability

Wrap every publish and delivery in a `tracing` span with fields
`messaging.system`, `messaging.destination`, `messaging.operation`
(`publish`/`process`), `messaging.message.id`, partition/offset where available,
and `outcome` (`ok`/`error`/`dead_letter`). This connects a message to the
existing `rust-boot-observability` pipeline in addition to the existing
context-propagation headers; actuator health checks can follow later.

Convenience extension trait (not object-safe, but usable on any concrete transport)
mirroring `LoopbackBus`:

```rust
#[async_trait]
pub trait MessageTransportExt: MessageTransport {
    async fn emit(&self, topic: &str, payload: impl Into<Vec<u8>> + Send) -> Result<(), MessageError>;
    async fn emit_json(&self, topic: &str, body: &(impl Serialize + Sync)) -> Result<(), MessageError>;
    async fn emit_with(
        &self,
        topic: &str,
        payload: impl Into<Vec<u8>> + Send,
        context: Option<&RequestContext>,
    ) -> Result<(), MessageError>;
}
```

`emit*` stamps context exactly like `LoopbackBus::emit*`: `publish_headers` for
explicit context, `publish_from_current` otherwise, then merges into
`MessageEnvelope::headers_mut()`.

**Security rule at the transport edge:** `MessageEnvelope::headers_mut()` is
public, so a caller could insert an `authorization` header manually. Every
transport's `send` (and `emit*` through it) strips
`rust_boot_core::context::AUTHORIZATION_HEADER` before the message reaches the
broker — the same rule `publish_headers` enforces, applied as defence in depth.
On the inbound side `consume_context` already extracts through the
`NoCredential` view; adapters should also strip that key from the headers exposed
to handlers so a forged credential is not readable via
`MessageEnvelope::headers()`. The existing `LoopbackBus` behaviour and tests stay
unchanged.

Adapter construction follows the existing `from_config` pattern:

```rust
let kafka = KafkaTransport::from_config(&config).await?;
```

For configuration-driven selection without auto-registration, add a small
provider enum and helper (`src/provider.rs`), mirroring `CacheProvider` and
`SecretProvider`:

```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessagingProvider {
    #[default]
    Kafka,
    Rabbitmq,
    Amqp,
    Activemq,
    Pulsar,
    IbmMq,
}

impl MessagingProvider {
    pub fn as_str(self) -> &'static str { /* "kafka", "rabbitmq", ... */ }
    pub fn feature(self) -> &'static str { /* "kafka", "rabbitmq", ... */ }
}

/// Build the transport named by `messaging.provider`. Does not register
/// anything in the DI container.
pub async fn transport_from_config(
    config: &rust_boot_core::Config,
) -> Result<Arc<dyn MessageTransport>, MessageError>;
```

If the selected provider's feature was not compiled in, `transport_from_config`
returns a `MessageError::Config` naming the required `messaging-<provider>`
feature, following the error wording in `rust-boot-autoconfigure/src/cache.rs`.
This gives config-driven provider selection (`messaging.provider: kafka`) while
respecting the fact that `AutoConfigureFn` is synchronous and connections are
asynchronous; it does not weaken the “no broker is auto-registered” rule below.

Each transport holds its own `PropagationPolicy` (default
`PropagationPolicy::default()`, overridable via `with_policy`), matching
`LoopbackBus`.

### Small changes to existing types

- `MessageEnvelope` (`rust-boot-messaging/src/envelope.rs`):
  - Add an optional broker key (`key: Option<Vec<u8>>`, `with_key`, `key()`) —
    Kafka/Pulsar partition keys need it, and it is absent today.
  - Add `MessageEnvelope::from_parts(topic, headers, payload)` to reconstruct
    inbound messages without extra clones.
  - Existing constructors and getters stay unchanged.
- `MessageError`:
  - Add `Transport { broker: &'static str, reason: String }`,
    `Ack { broker: &'static str, reason: String }`, and
    `Config(#[from] rust_boot_core::ConfigError)`.
  - Mark `MessageError` `#[non_exhaustive]` so future adapter errors do not
    break exhaustive matches.
- `rust-boot-framework/Cargo.toml`:
  - Keep `messaging = ["dep:rust-boot-messaging"]`.
  - Add umbrella features: `messaging-kafka`, `messaging-confluent-kafka`,
    `messaging-kafka-schema-registry`, `messaging-amqp`, `messaging-activemq`,
    `messaging-rabbitmq`, `messaging-pulsar`, `messaging-ibm-mq`, each forwarding to the
    corresponding `rust-boot-messaging/*` feature.
- `rust-boot-messaging/Cargo.toml`:

```toml
[dependencies]
tokio = { workspace = true, features = ["time"] }
tracing = { workspace = true }

rdkafka = { version = "0.40", optional = true, default-features = false, features = ["tokio", "ssl-vendored", "sasl", "zstd", "libz"] }
lapin = { version = "4.13", optional = true, default-features = false, features = ["tokio", "rustls", "rustls--ring"] }
fe2o3-amqp = { version = "0.18", optional = true, default-features = false, features = ["rustls", "scram", "tracing"] }
pulsar = { version = "6.9", optional = true, default-features = false, features = ["tokio-rustls-runtime-ring", "compression", "protobuf-src"] }
# `mqai` is required by mqi 0.4.1's own dlopen2 test module (upstream cfg bug).
mqi = { version = "0.4", optional = true, default-features = false, features = ["dlopen2", "mqai", "mqc_9_3_0_0"] }
dlopen2 = { version = "0.9", optional = true }
# Exact pin: 6.1.0 needs jsonschema 0.63 (regex ^1.13.2), conflicting with
# valkey-glide/glide-core regex =1.13.1; 6.0.0 uses jsonschema 0.59.
schema_registry_converter = { version = "=6.0.0", optional = true, default-features = false, features = ["futures", "avro", "json", "rustls_tls"] }
futures-util = { version = "0.3", optional = true, default-features = false, features = ["std"] }

[features]
kafka = ["dep:rdkafka"]
confluent-kafka = ["kafka"]
kafka-schema-registry = ["kafka", "dep:schema_registry_converter"]
amqp = ["dep:fe2o3-amqp"]
activemq = ["amqp"]
rabbitmq = ["dep:lapin", "dep:futures-util"]
pulsar = ["dep:pulsar", "dep:futures-util"]
ibm-mq = ["dep:mqi", "dep:dlopen2"]
```

`rdkafka` uses its default configure/make build (no `cmake-build`) plus
`ssl-vendored` (self-contained TLS/SASL, needs a C/OpenSSL build toolchain).
Split `kafka` and `kafka-tls` if build time matters.

**Implementation status (2026-12-25):** the shared contract and all adapters are
implemented behind these features. `cargo test -p rust-boot-messaging
--all-features` runs 72 unit tests. IBM MQ v1 supports queue destinations only;
`destination-type: topic` fails fast with a config error. Real-broker Docker
integration tests remain env-gated.

## Per-broker mapping

| Concern | Kafka / Confluent (`rdkafka`) | RabbitMQ (`lapin`) | AMQP 1.0 / ActiveMQ (`fe2o3-amqp`) | Pulsar (`pulsar`) | IBM MQ (`mqi`) |
|---|---|---|---|---|---|
| Topic → destination | Kafka topic | exchange + routing key; default exchange `""` + routing key = topic, or configured exchange/queue | AMQP address from `topic`, with optional prefix/routing mode | Pulsar topic | MQ queue name (default) or MQ topic |
| Headers | record headers (UTF-8 strings) | AMQP `FieldTable` entries; `content-type` also on `BasicProperties` | `application-properties` map; `content_type` property | message `properties: HashMap<String,String>` | MQ message properties |
| `MessageEnvelope::key` | Kafka record key | optional routing/`message_id` | message-id / subject | `partition_key` | MQ message id/correlation id |
| Payload | bytes | bytes | binary body/data section | bytes | bytes or string (binary-safe `get_data`/`put_message`) |
| Success | commit offset after handler `Ok` | `basic_ack` | `Receiver::accept` | `consumer.ack` | MQ syncpoint commit / get |
| Failure | no offset commit; retry/backoff or DLQ, never silently skip | `basic_nack(requeue)` | `Receiver::reject`/`release` | `consumer.nack` | MQ backout / rollback |

### Kafka and Confluent Kafka

- Use `rdkafka::producer::FutureProducer` and `rdkafka::consumer::StreamConsumer`.
- Configure with `rdkafka::ClientConfig`: `bootstrap.servers`, `group.id`,
  `client.id`, `security.protocol`, `sasl.mechanism`, `sasl.username`,
  `sasl.password`, `ssl.ca.location`, `auto.offset.reset`,
  `enable.auto.commit=false`, plus an `extra` `BTreeMap<String, String>`
  pass-through for librdkafka properties not modeled by `KafkaConfig`.
- Publish: `FutureRecord::to(topic).payload(bytes).key(key)` with `OwnedHeaders`
  built from `MessageHeaders::to_pairs()`.
- Consume: `StreamConsumer::subscribe`, loop `consumer.recv()`, map
  `BorrowedMessage` headers/payload to `MessageEnvelope`, restore context with
  `consume_context`, invoke handler, then `commit_message` only on `Ok`. On
  handler `Err`, do not commit; retry with configurable backoff or publish to an
  optional dead-letter topic (both configurable).
- Confluent Cloud uses the same struct: `security-protocol = "sasl_ssl"`,
  `sasl-mechanism = "PLAIN"`, API key/secret as username/password.
- `kafka-schema-registry` feature optionally wires `schema_registry_converter`
  for Confluent Schema Registry Avro/JSON/Protobuf framing.
- Config prefix: `messaging.kafka` (`KafkaConfig` with
  `#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]`).

### RabbitMQ

- Use `lapin::Connection`,
  `ConnectionProperties::default().enable_auto_recover()`, a connection-level
  `Channel`, and per-topic publishers/consumers.
- Publish: `basic_publish(exchange, routing_key = envelope.topic(),
  BasicPublishOptions, payload, BasicProperties)` with `content_type` and
  `headers: FieldTable`.
- Consume: `basic_consume` with manual ack (`no_ack = false`), `basic_qos`
  prefetch; loop and call handler; `basic_ack` on success, `basic_nack` on error
  with configurable `requeue-on-error`.
- Topology: `declare` flag (default off in production; on in tests) to declare
  the exchange/queue/binding; default exchange `""` lets `topic` be a queue name,
  or `exchange` + routing key mapping when configured.
- Config prefix: `messaging.rabbitmq` (`uri`, `exchange`, `exchange-kind`,
  `durable`, `prefetch-count`, `requeue-on-error`, `declare-topology`).

### AMQP 1.0 and ActiveMQ

- Use `fe2o3_amqp::Connection`, `Session`, `Sender`, `Receiver`.
- Connection: `Connection::builder().container_id(...).open(url).await`; links
  via `Sender::attach(&mut session, link_name, target_address)` and
  `Receiver::attach(&mut session, link_name, source_address)`. Because link
  operations take `&mut`, each link will live behind an
  `Arc<tokio::sync::Mutex<...>>` or a small per-link actor; document this.
- Publish: build an AMQP message with binary body,
  `application_properties` from `MessageHeaders`, `content_type` from
  `content-type`; await outcome with timeout; map rejected outcomes to
  `MessageError::Transport`.
- Consume: `receiver.recv::<Vec<u8>>()`; map `application_properties` to
  `MessageHeaders`; restore context; `receiver.accept(&delivery)` on `Ok`,
  `receiver.reject` or `release` on `Err` (configurable).
- ActiveMQ: `activemq = ["amqp"]` alias; target address is configurable
  (ActiveMQ Artemis addresses, ActiveMQ Classic destination names). No OpenWire
  implementation.
- Config prefix: `messaging.amqp` (`url`, `container-id`,
  `link-prefix`/`address-prefix`, `credit`, `settle-on-error`).

### Apache Pulsar

- Use `pulsar::{Pulsar, TokioExecutor}` with `Producer::builder` /
  `Consumer::builder`.
- Publish `pulsar::producer::Message { payload, properties: MessageHeaders map,
  partition_key: envelope.key().map(...) }`.
- Consume with `with_subscription(...)` and
  `with_subscription_type(SubType::Exclusive|Shared|Failover|KeyShared)`;
  `ack()` on success, `nack()` on error.
- Keep `default-features = false` and select a Tokio rustls runtime +
  `compression`; `protobuf-src` builds protoc. The `telemetry` feature is omitted
  because in `pulsar 6.9.1` its tracing wrappers overflow the default 2 MiB Tokio
  worker stack in debug builds.
- Config prefix: `messaging.pulsar` (`service-url`, `auth-token`/auth settings,
  `subscription`, `subscription-type`, `consumer-name`).

### IBM MQ

- Use `mqi` with the `dlopen2` feature and no default `link` feature, so the
  crate builds without IBM MQ installed; at runtime the IBM MQ client library
  must be discoverable (`MQ_HOME`/`LD_LIBRARY_PATH`/`DYLD_LIBRARY_PATH`).
  Optionally expose an `ibm-mq-link` feature for compile-time linking.
- IBM MQI is synchronous, so every MQI call runs inside
  `tokio::task::spawn_blocking`. Do **not** share a connection across threads
  casually: `mqi`'s connection threading marker
  (`ThreadNone`/`ThreadNoBlock`/`ThreadBlock`) controls `Send`/`Sync` and MQ
  connection-sharing options; use a dedicated worker/actor owning the
  `Connection`.
- Publish through `Object::put_message` / `Connection::put_message`, mapping
  `MessageHeaders` to MQ properties (`mqi::Properties`) and payload bytes to
  the message data.
- Consume through `Object::get_data` with wait/timeout and `Properties` to read
  headers; `MQGMO_SYNCPOINT` + `Syncpoint::commit` on success and
  `Syncpoint::backout` on handler failure.
- Destination mapping: `destination-type = "queue"` (default) maps
  `envelope.topic()` to an MQ queue name; `"topic"` maps it to an MQ topic +
  `Subscription`.
- Config prefix: `messaging.ibm-mq` (`connection-name`, `channel`,
  `queue-manager`, `username`, `password`, `destination-type`, `wait-ms`).

## Configuration shape

All broker configs are plain serde structs extracted with
`Config::extract_prefix` and kebab-case field naming to match existing framework
config:

```yaml
messaging:
  provider: kafka                   # used by transport_from_config; explicit construction may ignore it
  kafka:
    brokers: ["localhost:9092"]
    group-id: rust-boot-app
    client-id: rust-boot-app
    security-protocol: sasl_ssl     # plaintext | ssl | sasl_plaintext | sasl_ssl
    sasl-mechanism: PLAIN
    sasl-username: ...
    sasl-password: ...
    auto-offset-reset: earliest
  rabbitmq:
    uri: amqp://guest:guest@localhost:5672/%2f
    exchange: ""
    prefetch-count: 16
    requeue-on-error: true
  amqp:
    url: amqp://guest:guest@localhost:5672
    container-id: rust-boot-app
  pulsar:
    service-url: pulsar://localhost:6650
    subscription: rust-boot-app
    subscription-type: shared
  ibm-mq:
    connection-name: "localhost(1414)"
    channel: "DEV.APP.SVRCONN"
    queue-manager: "QM1"
    username: app
    password: ...
    destination-type: queue
```

No broker is auto-registered by default. `LoopbackBus` is deliberately not
auto-configured today, and the same reasoning applies here: an app that silently
gets a real or in-memory broker without an explicit choice would be a bug.
Broker transports are constructed explicitly in `main`/`builder_with` — either
with `KafkaTransport::from_config(&config).await?` or with the explicit
`transport_from_config(&config).await?` helper, which reads
`messaging.provider` — and optionally registered as concrete leaves for `Inject`.

## Tests and CI

1. **Unit tests (no Docker, default `cargo test --workspace`):**
   - `From`/`from_config` parsing, defaults, `deny_unknown_fields`, validation
     errors for each config prefix.
   - Pure header/payload mapping functions for each adapter (e.g.
     `MessageEnvelope` ↔ Kafka headers, RabbitMQ `FieldTable`, AMQP
     application properties, Pulsar properties, MQ properties); test with
     fixture values, no broker.
   - Security propagation contract per adapter: stamping uses
     `publish_headers`/`publish_from_current`; `send` and `emit*` strip a
     manually inserted `authorization` header before publishing; inbound
     `consume_context` hides forged `authorization`; correlation/traceparent/
     whitelisted tenant survive; content-type round trips.
   - Error mapping for representative broker error strings.
   - `MessagingCapabilities` flags are consistent with the adapter's behaviour;
     `transport_from_config` selects each compiled-in provider and reports a
     config error naming the Cargo feature for a non-compiled provider.
   - Retry/DLQ unit tests over an in-memory fake transport: `Ok` acks once,
     `Err` retries up to `max_attempts` with backoff, exhausted attempts reach
     the DLQ destination with the reason headers.
   - Existing `LoopbackBus` tests remain unchanged.
2. **Shared transport conformance suite:**
   - One reusable async function, e.g.
     `async fn assert_transport_conformance(transport: Arc<dyn MessageTransport>)`,
     asserting: JSON envelope round trip, header/content-type preservation,
     `Ok` acks without redelivery, `Err` follows retry/DLQ policy, manual
     `ack`/`nack`/`reject` works when `capabilities().manual_ack` is true,
     `Subscription::close()` stops consumption, and capabilities match
     observed behaviour.
   - Run it against `LoopbackBus` (always, in unit tests) and against each
     Docker-backed adapter when integration tests are enabled.
3. **Integration tests (env-gated, Kafka implemented):**
   - `tests/common/mod.rs` + `tests/it_kafka.rs`; `testcontainers = "0.29"` as a
     dev-dependency, `integration-tests` Cargo feature, `apache/kafka:3.9.0` KRaft
     container on host port 19092 (override via `RUST_BOOT_MESSAGING_IT_KAFKA_PORT`).
   - Run:
     `RUST_BOOT_MESSAGING_IT=1 cargo test -p rust-boot-messaging --features integration-tests,kafka --test it_kafka -- --nocapture`.
     Without `RUST_BOOT_MESSAGING_IT=1` the test returns immediately.
   - Covered: round trip, `emit_json` + context restoration, headers/content-type/key,
     outbound `authorization` stripping, manual ack, manual nack/redelivery, retry
     policy, dead-letter destination, and `Subscription::close()`.
   - Additional implemented adapters: `tests/it_rabbitmq.rs` (`rabbitmq:4`),
     `tests/it_amqp.rs` (`apache/activemq-artemis:2.44.0`), `tests/it_pulsar.rs`
     (`apachepulsar/pulsar:4.0.5`, standalone; waits for `Created namespace public/default`).
     All use the shared `run_conformance` suite in `tests/common/mod.rs`.
   - Pending: IBM MQ (`icr.io/ibm-messaging/mq`, license acceptance env plus the host
     IBM MQ client library for `dlopen2`).
4. **`ci.sh`:**
   - Add feature checks for each adapter (e.g.
     `-p rust-boot-messaging --features kafka`, `--features rabbitmq`,
     `--features amqp`, `--features pulsar`, `--features ibm-mq`) if the build
     prerequisites are satisfied; otherwise put them in a dedicated CI job that
     installs `cmake`, `libssl-dev`, `protobuf-compiler` (or enable
     `pulsar/protobuf-src`).
   - DOCS.rs metadata decision: do not use `all-features = true` for messaging
     if `ibm-mq`/`rdkafka`/`pulsar` make docs.rs builds fragile; either docs
     default features only or list the pure-Rust adapters explicitly.
   - `Cargo.lock` will gain all optional broker crates even when features are
     off; `cargo audit` will scan them too. Note `pulsar` pulls `chrono`, joining
     the existing unmaintained warning.

## Documentation / ADR updates

- Add **ADR-0031: Messaging broker adapters** documenting:
  - chosen crates and versions, license/MSRV/build requirements;
  - wrapper-only rule (no protocol implementation);
  - one boundary crate (`rust-boot-messaging`) with feature-gated provider
    modules; explicitly reject a separate `rust-boot-messaging-core` or
    per-provider crates, citing ADR-0028 and ADR-0030;
  - the preserved security rule (no `Authorization` outbound or inbound,
    no-credential carrier view, and `send` strips it as defence in depth);
  - the capability model, automatic vs manual acknowledgement, delivery
    metadata, and at-least-once defaults;
  - shared retry/DLQ policy and the default of no auto-configuration, with
    explicit `transport_from_config` provider selection;
  - feature flags and the docs.rs decision (no `all-features = true` on
    `rust-boot-messaging` because of native `rdkafka`/`pulsar`/`mqi` builds);
  - ActiveMQ via AMQP 1.0 (no OpenWire), Confluent via Kafka + optional Schema
    Registry, IBM MQ via `mqi`.
- Update `docs/hld/04-context-propagation.md` §7 and
  `docs/lld/08-rust-boot-observability.md` §4 (currently says "broker still v2 /
  ADR-gated").
- Update `rust-boot-messaging/src/lib.rs` crate docs and
  `rust-boot-messaging/README.md` with per-broker sections, feature/Cargo
  snippets, config examples, Docker quick-starts.
- Update root `README.md` Messaging row, `rust-boot-framework/src/lib.rs`
  feature table, `progress-plan.md`, and analysis references if needed.

## Suggested implementation order

1. **Phase 0 — Shared contract:** add `transport.rs` (`MessageTransport`,
   `MessagingCapabilities`, `ConsumeOptions`, `Subscription`), `delivery.rs`
   (`ReceivedMessage`, `DeliveryMetadata`, `Acknowledger`,
   `AcknowledgementMode`), `retry.rs` (`RetryPolicy`, `DeadLetterPolicy`),
   `provider.rs` (`MessagingProvider`, `transport_from_config`), `MessageError`
   variants, `MessageEnvelope` key/from_parts, feature scaffolding; add unit
   tests and the shared conformance suite. Add ADR-0031 draft.
2. **Phase 1 — Kafka + Confluent:** `broker/kafka.rs` with `rdkafka`; optional
   `kafka-schema-registry` later. Cover two issue items with one adapter.
3. **Phase 2 — RabbitMQ + AMQP 1.0 + ActiveMQ:** `broker/rabbitmq.rs`
   (`lapin`) and `broker/amqp.rs` (`fe2o3-amqp`); `activemq` alias.
4. **Phase 3 — Apache Pulsar:** `broker/pulsar.rs`.
5. **Phase 4 — IBM MQ:** `broker/ibm_mq.rs` with blocking-to-async bridge and
   runtime `dlopen2` loading.
6. **Phase 5 — Integration tests, CI matrix, docs/README/CHANGELOG/release.**

## Decisions to confirm before implementation

Recommended answers (to be recorded in ADR-0031 when confirmed):

1. **Pulsar:** use `pulsar` 6.9.1 (established, StreamNative). Keep
   `protobuf-src` conditional (an optional feature) if build time matters,
   otherwise document the `protoc` prerequisite; use `magnetar-driver` 2.4.1
   only as a fallback if `protoc`-free builds become more important.
2. **Kafka:** single `kafka` feature with `rdkafka` built with
   `ssl-vendored`/`cmake-build` so TLS/SASL works out of the box. Split
   `kafka` + `kafka-tls` only if CI/build time becomes a real problem.
3. **Confluent Schema Registry:** keep `kafka-schema-registry` as an optional
   feature and do not put it in the first pass. The Confluent item is satisfied
   by the Kafka adapter plus documentation that Confluent Cloud uses
   `sasl_ssl`/`PLAIN` against the same transport.
4. **Auto-configuration:** no auto-registration in v1; broker transports are
   explicitly constructed in app bootstrap. Provide the explicit
   `transport_from_config(&config)` helper (`messaging.provider: kafka`) so
   configuration-driven selection still works without weakening the
   “no silent broker” rule. Revisit auto-configuration only if async starter
   registration is introduced later.
