# LLD 12 — `rust-boot-messaging`

**Purpose:** Specify the broker-independent messaging contract and the broker adapters in
`rust-boot-messaging`: the transport SPI, capabilities, acknowledgement and delivery
handles, retry/dead-letter policy, provider selection, configuration structs, feature
flags and per-broker mapping rules.

**Feeds from:** HLD-06 `docs/hld/06-messaging.md`, ADR-0031, ADR-0001, ADR-0006,
ADR-0008, ADR-0012, ADR-0014, ADR-0016, ADR-0019, ADR-0028, ADR-0030, and the planning
document `rust-boot-messaging-implementation-plan.md`.

**Feeds into:** `lld/08-rust-boot-observability.md` §4 (carrier binding + spans),
`docs/hld/04-context-propagation.md` §7 (event propagation rules),
`lld/02-rust-boot-autoconfigure.md` (no messaging module in v1),
`lld/06-mapping-table.md` (Spring mapping).

**Status:** implemented behind Cargo features (2026-12-25). The default build keeps
the v1 contract (`MessageHeaders`, `MessageEnvelope`, `MessageHandler`, propagation
helpers, `LoopbackBus`); adapters exist under `broker/*` and `schema_registry.rs`.
Unit tests pass with `--all-features` (72 tests); real-broker integration tests are
env-gated (`RUST_BOOT_MESSAGING_IT=1`).

---

## 1. Crate layout and Cargo features

```text
rust-boot-messaging/
  Cargo.toml
  src/
    lib.rs          existing re-exports + feature-gated modules
    carrier.rs      existing MessageHeaders (unchanged)
    envelope.rs     existing MessageEnvelope, MessageHandler, MessageError (+ variants)
    propagate.rs    existing publish_headers / publish_from_current / consume_context
    loopback.rs     existing LoopbackBus (unchanged)
    transport.rs    NEW MessageTransport, MessagingCapabilities, ConsumeOptions, Subscription,
                     MessageTransportExt
    delivery.rs     NEW AcknowledgementMode, DeliveryMetadata, Acknowledger,
                     ReceivedMessage, DeliveryHandler
    retry.rs        NEW RetryPolicy, DeadLetterPolicy, DLQ header constants
    provider.rs     NEW MessagingProvider, transport_from_config(&Config)
    config.rs       NEW MessagingConfig + per-broker/consumer serde structs
    dispatch.rs     NEW shared context restore, retry loop, DLQ publish
    schema_registry.rs  NEW (feature = "kafka-schema-registry") Confluent SrSettings helper
    broker/
      mod.rs
      kafka.rs      feature = "kafka"       (Apache Kafka + Confluent Kafka)
      rabbitmq.rs   feature = "rabbitmq"    (AMQP 0-9-1 via lapin)
      amqp.rs       feature = "amqp"        (AMQP 1.0 via fe2o3-amqp; also ActiveMQ)
      pulsar.rs     feature = "pulsar"
      ibm_mq.rs     feature = "ibm-mq"
```

There is **no** `rust-boot-messaging-core` crate and **no** per-provider crate. ADR-0028
(`rust-boot-cache`) and ADR-0030 (`rust-boot-secrets`) established the one-boundary-crate
rule; provider SDKs are optional dependencies selected by Cargo features.

### 1.1 `Cargo.toml` (planned)

```toml
[package]
name = "rust-boot-messaging"
version.workspace = true
edition.workspace = true
license.workspace = true
rust-version.workspace = true
authors.workspace = true
repository.workspace = true
documentation = "https://docs.rs/rust-boot-messaging"
readme = "README.md"
description = "ContextCarrier message-header binding and broker adapters for rust-boot (ADR-0031)."

[dependencies]
rust-boot-core = { workspace = true }
serde = { workspace = true }
serde_json = { workspace = true }
thiserror = { workspace = true }
tokio = { workspace = true, features = ["time"] }
tracing = { workspace = true }

# Broker clients — one Cargo feature each (ADR-0031).
rdkafka = { version = "0.40", optional = true, default-features = false, features = ["tokio", "ssl-vendored", "sasl", "zstd", "libz"] }
lapin = { version = "4.13", optional = true, default-features = false, features = ["tokio", "rustls", "rustls--ring"] }
fe2o3-amqp = { version = "0.18", optional = true, default-features = false, features = ["rustls", "scram", "tracing"] }
pulsar = { version = "6.9", optional = true, default-features = false, features = ["tokio-rustls-runtime-ring", "compression", "protobuf-src"] }
mqi = { version = "0.4", optional = true, default-features = false, features = ["dlopen2", "mqai", "mqc_9_3_0_0"] }
dlopen2 = { version = "0.9", optional = true }
schema_registry_converter = { version = "=6.0.0", optional = true, default-features = false, features = ["futures", "avro", "json", "rustls_tls"] }
futures-util = { version = "0.3", optional = true, default-features = false, features = ["std"] }

[dev-dependencies]
tokio = { workspace = true }
testcontainers = { workspace = true }

[features]
default = []
kafka = ["dep:rdkafka"]
confluent-kafka = ["kafka"]
kafka-schema-registry = ["kafka", "dep:schema_registry_converter"]
amqp = ["dep:fe2o3-amqp"]
activemq = ["amqp"]
rabbitmq = ["dep:lapin", "dep:futures-util"]
pulsar = ["dep:pulsar", "dep:futures-util"]
ibm-mq = ["dep:mqi", "dep:dlopen2"]
```

Notes:

- `default = []`: the default build is the existing v1 contract.
- `confluent-kafka` is an alias for `kafka`; Confluent Cloud speaks the Kafka protocol
  (`rdkafka` handles it).
- `activemq` is an alias for `amqp`; ActiveMQ Classic/Artemis speak AMQP 1.0.
- No `[package.metadata.docs.rs] all-features = true`: `rdkafka`, `pulsar` and `mqi`
  have native build requirements that would make docs.rs builds fragile.
- `rdkafka` uses its default configure/make build (no `cmake-build`), with
  `ssl-vendored`, `sasl`, `zstd`, `libz` and `tokio`; split `kafka`/`kafka-tls` if
  build time becomes a real problem.
- `pulsar`'s `protobuf-src` builds protoc with cmake; it can be made optional if build
  time outweighs the `protoc` prerequisite.
- `mqi` enables `mqai` as well as `dlopen2`/`mqc_9_3_0_0` because mqi 0.4.1's own
  `dlopen2` test module references `MqaiLibrary` without gating it on `mqai`.
- `schema_registry_converter` is pinned to `=6.0.0` (with `json` enabled): `6.1.0`
  pulls `jsonschema 0.63` (`regex ^1.13.2`), conflicting with `valkey-glide`'s
  `glide-core` pin `regex =1.13.1`; `6.0.0` uses `jsonschema 0.59` and resolves with
  `regex 1.13.1`.

### 1.2 Umbrella features (`rust-boot-framework/Cargo.toml`)

```toml
messaging = ["dep:rust-boot-messaging"]
messaging-kafka = ["messaging", "rust-boot-messaging/kafka"]
messaging-confluent-kafka = ["messaging", "rust-boot-messaging/confluent-kafka"]
messaging-kafka-schema-registry = ["messaging-kafka", "rust-boot-messaging/kafka-schema-registry"]
messaging-amqp = ["messaging", "rust-boot-messaging/amqp"]
messaging-activemq = ["messaging", "rust-boot-messaging/activemq"]
messaging-rabbitmq = ["messaging", "rust-boot-messaging/rabbitmq"]
messaging-pulsar = ["messaging", "rust-boot-messaging/pulsar"]
messaging-ibm-mq = ["messaging", "rust-boot-messaging/ibm-mq"]
```

No `rust-boot-autoconfigure` messaging module is added in v1 (see §6).

---

## 2. Existing types and additive changes

`rust-boot-messaging/src/envelope.rs` currently defines:

- `CONTENT_TYPE_HEADER = "content-type"`
- `MessageError { Payload(serde_json::Error), Context(ContextError), Handler { topic, reason } }`
- `MessageEnvelope { topic, headers, payload }` with `new`, `json`, `topic`, `headers`,
  `headers_mut`, `payload`, `content_type`, `payload_json<T>`
- `MessageHandler::handle(&self, message: &MessageEnvelope) -> Result<(), MessageError>`

Additive changes:

### 2.1 `MessageEnvelope`

```rust
impl MessageEnvelope {
    /// Optional broker key (Kafka record key / Pulsar partition_key / AMQP message-id).
    pub fn key(&self) -> Option<&[u8]>;
    pub fn with_key(mut self, key: impl Into<Vec<u8>>) -> Self;
    pub fn set_key(&mut self, key: Option<Vec<u8>>);

    /// Reconstruct an inbound message without extra clones.
    pub fn from_parts(
        topic: impl Into<String>,
        headers: crate::MessageHeaders,
        payload: impl Into<Vec<u8>>,
    ) -> Self;
}
```

Existing constructors and getters are unchanged and keep their current behaviour.

### 2.2 `MessageError`

```rust
#[non_exhaustive]
pub enum MessageError {
    Payload(#[from] serde_json::Error),
    Context(#[from] ContextError),
    Handler { topic: String, reason: String },
    Transport { broker: &'static str, reason: String },
    Ack { broker: &'static str, reason: String },
    Config(#[from] rust_boot_core::ConfigError),
}
```

`Transport` is for publish/connect/consume failures; `Ack` is for failure to
acknowledge, nack, reject or commit a delivery; `Config` is for bad configuration or a
provider whose Cargo feature is not compiled in.

---

## 3. Transport SPI (`src/transport.rs`)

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

    /// Propagation policy used by `MessageTransportExt` and consume context
    /// restoration (default `PropagationPolicy::default()`, overridable with
    /// `with_policy`).
    fn propagation_policy(&self) -> &PropagationPolicy;

    /// Publish one fully prepared envelope. The `Authorization` header is
    /// stripped before it reaches the broker; every other header is sent as given.
    /// Returns after the broker acknowledges the publish.
    async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError>;

    /// Start consuming `topic` and invoke `handler` per delivery in automatic
    /// acknowledgement mode (`Ok` → ack/commit, `Err` → retry/nack/DLQ).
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

    /// Object-safe downcast for provider-specific extensions.
    fn as_any(&self) -> &dyn std::any::Any;
}

#[derive(Clone, Debug)]
pub struct ConsumeOptions {
    pub acknowledgement: AcknowledgementMode, // default: Automatic
    pub concurrency: usize,                  // default: 1
    pub retry: RetryPolicy,
    pub dead_letter: DeadLetterPolicy,
}

impl Default for ConsumeOptions { /* Automatic, 1, RetryPolicy::default(), DeadLetterPolicy::default() */ }

pub struct Subscription {
    // owns the spawned consumer task(s) and a shutdown signal
}

impl Subscription {
    /// Stops consuming, drains in-flight deliveries, then acks/closes cleanly.
    pub async fn close(self) -> Result<(), MessageError>;
}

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

`MessageTransportExt` is implemented for every `T: MessageTransport + ?Sized` (or via a
blanket impl). `emit*` stamps context exactly like `LoopbackBus::emit*`:

1. `publish_headers(&policy, ctx)` when an explicit context is supplied;
2. `publish_from_current(&policy)` otherwise;
3. merge the result into `message.headers_mut()`;
4. call `send(&message)`.

Each transport owns a `PropagationPolicy` (default `PropagationPolicy::default()`,
overridable via `with_policy`), matching `LoopbackBus`.

### 3.1 Capability semantics

| Flag | Meaning |
|---|---|
| `consumer_groups` | Broker has a native consumer-group / shared-subscription concept. |
| `partitioning` | Producer can choose a partition/ordering key. |
| `manual_ack` | `consume_with` + `Acknowledger` are supported. |
| `ordering` | Ordered delivery is guaranteed (Kafka: per partition only). |
| `dead_letter` | Broker has native DLQ support; Kafka reports `false` (adapter-side DLQ topic only). |
| `transactions` | Broker transactions are supported (not necessarily exposed in v1). |
| `batching` | Client supports batched publish/consume. |

Adapters return the capabilities of their configured client, and the conformance suite
asserts flags against observed behaviour.

---

## 4. Delivery and acknowledgement (`src/delivery.rs`)

`MessageHandler` remains the automatic-ack contract. Manual acknowledgement uses a
separate delivery handle, because acknowledgement is a broker delivery operation rather
than message data:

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

    pub fn ack(&self) -> impl std::future::Future<Output = Result<(), MessageError>> + '_ {
        self.acknowledger.clone().ack()
    }
    pub fn nack(&self, requeue: bool) -> impl std::future::Future<Output = Result<(), MessageError>> + '_ {
        self.acknowledger.clone().nack(requeue)
    }
    pub fn reject(&self) -> impl std::future::Future<Output = Result<(), MessageError>> + '_ {
        self.acknowledger.clone().reject()
    }
}

#[async_trait]
pub trait DeliveryHandler: Send + Sync {
    async fn handle(&self, delivery: ReceivedMessage) -> Result<(), MessageError>;
}
```

### 4.1 Per-broker mapping

| Operation | Kafka (`rdkafka`) | RabbitMQ (`lapin`) | AMQP 1.0 / ActiveMQ (`fe2o3-amqp`) | Pulsar (`pulsar`) | IBM MQ (`mqi`) |
|---|---|---|---|---|---|
| `ack` | commit message offset (`commit_message`) | `basic_ack(delivery_tag, multiple=false)` | `receiver.accept(&delivery)` | `consumer.ack(&message)` | `Syncpoint::commit` |
| `nack(requeue)` | no commit + seek/backoff (or retry topic) | `basic_nack(tag, multiple=false, requeue)` | `release`/`reject` per config | `consumer.nack(&message)` | syncpoint backout / rollback |
| `reject` | no commit + DLQ publish, or seek past per config | `basic_nack(requeue=false)` | `receiver.reject(&delivery)` | `consumer.nack(&message)` + broker DLQ | backout to backout queue |
| `DeliveryMetadata` | `message_id`, `partition`, `offset`, no redelivery flag (attempt count) | `delivery_tag` as message id, no partition/offset, `redelivered` from properties where available | message-id, no partition/offset, delivery-count from header if present | message id, partition if available, no offset, redelivery flag if available | message id/sequence, no partition, backout count as redelivered |

### 4.2 Automatic mode

The adapter runs one delivery at a time (or `concurrency` handlers) and:

- on `handler.handle(&envelope).await == Ok(())` → `ack`;
- on `Err(error)` → apply `RetryPolicy`/`DeadLetterPolicy` (§5); the message is never
  silently skipped;
- if the ack/commit itself fails → return/log `MessageError::Ack` and leave the
  message unacknowledged (broker redelivery).

---

## 5. Retry and dead-letter policy (`src/retry.rs`)

```rust
#[derive(Clone, Debug)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub initial_backoff: std::time::Duration,
    pub multiplier: f64,
    pub max_backoff: std::time::Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 1,
            initial_backoff: std::time::Duration::from_millis(100),
            multiplier: 2.0,
            max_backoff: std::time::Duration::from_secs(30),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeadLetterPolicy {
    pub destination: Option<String>,
    pub include_reason_headers: bool,
}

pub const DEAD_LETTER_ORIGINAL_TOPIC: &str = "x-original-topic";
pub const DEAD_LETTER_ATTEMPTS: &str = "x-delivery-attempts";
pub const DEAD_LETTER_REASON: &str = "x-dead-letter-reason";
```

### 5.1 Algorithm (automatic mode)

1. Receive a delivery and restore context via `consume_context` + `with_context`.
2. Call the handler.
3. On `Ok`: acknowledge/commit. Done.
4. On `Err`:
   - if `attempt < max_attempts`: compute backoff
     `min(max_backoff, initial_backoff * multiplier^(attempt-1))`, wait, and redeliver
     using the broker mechanism:
     - RabbitMQ: `basic_nack(requeue = true)`;
     - Pulsar: `nack()`;
     - AMQP 1.0: `release`/`reject` (configurable);
     - Kafka: do not commit; `seek` to the message offset and wait backoff, or publish to
       the retry topic;
     - IBM MQ: backout/rollback.
   - else if `DeadLetterPolicy::destination` is `Some(dest)`: publish the original
     payload and headers to `dest`, adding `x-original-topic`, `x-delivery-attempts`
     and (when `include_reason_headers`) `x-dead-letter-reason`, then acknowledge the
     original.
   - else: reject/requeue-or-drop according to the adapter's `settle-on-error` /
     `requeue-on-error` setting, and log.
5. Manual mode: the handler owns ack/nack/reject; returning `Err` logs the error and
   leaves settlement to the broker's default (documented per adapter).

At-least-once is the documented delivery guarantee. Kafka's DLQ is produced by the
adapter because Kafka has no broker-managed DLQ; RabbitMQ/AMQP/IBM MQ broker DLQs must
not be configured simultaneously with this framework policy.

---

## 6. Provider selection (`src/provider.rs`)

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
    /// The spelling used in `messaging.provider`.
    pub fn as_str(self) -> &'static str { /* "kafka", "rabbitmq", "amqp", "activemq", "pulsar", "ibm-mq" */ }

    /// The `rust-boot-messaging` Cargo feature that compiles it in.
    pub fn feature(self) -> &'static str { /* "kafka", "rabbitmq", ... */ }
}

/// Build the transport named by `messaging.provider`. Does not register anything
/// in the DI container.
pub async fn transport_from_config(
    config: &rust_boot_core::Config,
) -> Result<Arc<dyn MessageTransport>, MessageError>;
```

Behaviour:

1. Extract `messaging.provider` (default `Kafka`), plus the selected broker's section.
2. Dispatch under `#[cfg(feature = "…")]` to the corresponding `from_config`.
3. When the selected feature is not compiled in, return
   `MessageError::Config` with a message naming the required feature, following the
   wording in `rust-boot-autoconfigure/src/cache.rs`:
   `"messaging: provider \`kafka\` requires the \`messaging-kafka\` Cargo feature"`.
4. No DI registration, no background task start, no connection unless the selected
   adapter's `from_config` connects.

`rust-boot-autoconfigure` gains no messaging module in v1: `AutoConfigureFn` is
synchronous while broker connection is asynchronous. If async starter registration is
introduced later, the module would back off on an app-registered `dyn MessageTransport`.

---

## 7. Configuration model

All broker configs are plain serde structs (`Deserialize`, `#[serde(default,
deny_unknown_fields, rename_all = "kebab-case")]`) extracted with
`Config::extract_prefix`, matching the rest of the framework.

### 7.1 `messaging.provider` and broker sections

```yaml
messaging:
  provider: kafka                   # used by transport_from_config; explicit construction may ignore it
  consumer:                          # shared ConsumeOptions defaults (optional; consumed by adapters)
    acknowledgement-mode: automatic # automatic | manual
    concurrency: 1
    retry:
      max-attempts: 3
      initial-backoff-ms: 100
      multiplier: 2.0
      max-backoff-ms: 30000
    dead-letter-destination: null   # topic/queue/address, interpreted by the adapter
  kafka:
    brokers: ["localhost:9092"]
    group-id: rust-boot-app
    client-id: rust-boot-app
    security-protocol: sasl_ssl     # plaintext | ssl | sasl_plaintext | sasl_ssl
    sasl-mechanism: PLAIN
    sasl-username: ...
    sasl-password: ...
    auto-offset-reset: earliest
    extra: {}                        # raw librdkafka properties
  rabbitmq:
    uri: amqp://guest:guest@localhost:5672/%2f
    exchange: ""
    exchange-kind: direct
    durable: true
    prefetch-count: 16
    requeue-on-error: true
    declare-topology: false
  amqp:
    url: amqp://guest:guest@localhost:5672
    container-id: rust-boot-app
    address-prefix: null
    credit: 100
    settle-on-error: release            # release | reject
  pulsar:
    service-url: pulsar://localhost:6650
    auth-token: null
    subscription: rust-boot-app
    subscription-type: shared          # exclusive | shared | failover | key-shared
    consumer-name: null
  ibm-mq:
    connection-name: "localhost(1414)"
    channel: "DEV.APP.SVRCONN"
    queue-manager: "QM1"
    username: app
    password: ...
    destination-type: queue            # queue | topic
    wait-ms: 5000
```

### 7.2 Structs

| Struct / prefix | Fields |
|---|---|
| `MessagingConfig` (`messaging`) | `provider: MessagingProvider`; optional `consumer: ConsumerConfig`; optional per-broker sections `kafka`, `rabbitmq`, `amqp`, `pulsar`, `ibm_mq` |
| `ConsumerConfig` (`messaging.consumer`) | `acknowledgement_mode`, `concurrency`, `retry: RetryPolicy`, `dead_letter_destination: Option<String>` — converted into `ConsumeOptions`; `retry`/DLQ are never repeated per broker |
| `KafkaConfig` (`messaging.kafka`) | `brokers: Vec<String>`, `group_id`, `client_id`, `security_protocol`, `sasl_mechanism`, `sasl_username`, `sasl_password`, `ssl_ca_location`, `auto_offset_reset`, `extra: BTreeMap<String, String>`, `schema_registry: Option<SchemaRegistryConfig>` |
| `RabbitMqConfig` (`messaging.rabbitmq`) | `uri`, `exchange`, `exchange_kind`, `durable`, `prefetch_count`, `requeue_on_error`, `declare_topology` |
| `AmqpConfig` (`messaging.amqp`) | `url`, `container_id`, `address_prefix`, `link_prefix`, `credit`, `settle_on_error` |
| `PulsarConfig` (`messaging.pulsar`) | `service_url`, `auth_token`, `subscription`, `subscription_type`, `consumer_name` |
| `IbmMqConfig` (`messaging.ibm-mq`) | `connection_name`, `channel`, `queue_manager`, `username`, `password`, `destination_type`, `wait_ms` |

The broker-specific structs hold only connection and topology settings; `retry` and
dead-letter policy live in `ConsumeOptions`, passed explicitly to `consume_with` or
derived from the common `messaging.consumer` section.

---

## 8. Per-broker mapping and adapter notes

| Concern | Kafka / Confluent (`rdkafka`) | RabbitMQ (`lapin`) | AMQP 1.0 / ActiveMQ (`fe2o3-amqp`) | Pulsar (`pulsar`) | IBM MQ (`mqi`) |
|---|---|---|---|---|---|
| Topic → destination | Kafka topic | exchange + routing key; default exchange `""` + routing key = topic, or configured exchange/queue | AMQP address from `topic`, with optional prefix/routing mode | Pulsar topic | MQ queue name (default) or MQ topic |
| Headers | record headers (UTF-8 strings) | AMQP `FieldTable` entries; `content-type` also on `BasicProperties` | `application-properties` map; `content_type` property | message `properties: HashMap<String,String>` | MQ message properties |
| `MessageEnvelope::key` | Kafka record key | optional routing/`message_id` | message-id / subject | `partition_key` | MQ message id/correlation id |
| Payload | bytes | bytes | binary body/data section | bytes | bytes or string (binary-safe `get_data`/`put_message`) |
| Success | commit offset after handler `Ok` | `basic_ack` | `Receiver::accept` | `consumer.ack` | MQ syncpoint commit / get |
| Failure | no offset commit; retry/backoff or DLQ, never silently skip | `basic_nack(requeue)` | `Receiver::reject`/`release` | `consumer.nack` | MQ backout / rollback |

### 8.1 Kafka and Confluent Kafka

- `rdkafka::producer::FutureProducer`, `rdkafka::consumer::StreamConsumer`.
- `ClientConfig`: `bootstrap.servers`, `group.id`, `client.id`,
  `security.protocol`, `sasl.mechanism`, `sasl.username`, `sasl.password`,
  `ssl.ca.location`, `auto.offset.reset`, `enable.auto.commit=false`, plus `extra`
  pass-through.
- Publish: `FutureRecord::to(topic).payload(bytes).key(key)` with `OwnedHeaders` from
  `MessageHeaders::to_pairs()`.
- Consume: `StreamConsumer::subscribe`, `consumer.recv()`, map headers/payload to
  `MessageEnvelope`, `consume_context` + `with_context`, invoke handler, `commit_message`
  only on `Ok`. On `Err`, no commit; retry in place or publish to the optional
  dead-letter topic.
- Confluent Cloud: same struct with `security-protocol = "sasl_ssl"`,
  `sasl-mechanism = "PLAIN"`, API key/secret as username/password.
- `kafka-schema-registry`: optional wiring of `schema_registry_converter` for Confluent
  Schema Registry Avro/JSON/Protobuf framing.
- Config prefix: `messaging.kafka`.

### 8.2 RabbitMQ

- `lapin::Connection`, `ConnectionProperties::default().enable_auto_recover()`, a
  connection-level `Channel`, per-topic publishers/consumers.
- Publish: `basic_publish(exchange, routing_key = envelope.topic(),
  BasicPublishOptions, payload, BasicProperties)` with `content_type` and
  `headers: FieldTable`.
- Consume: `basic_consume` with `no_ack = false`, `basic_qos` prefetch; loop and call
  the handler; `basic_ack` on success, `basic_nack` on error with
  `requeue-on-error`.
- Topology: `declare-topology` flag (default off in production; on in tests) to declare
  exchange/queue/binding; default exchange `""` lets `topic` be a queue name, or
  `exchange` + routing-key mapping when configured.
- Config prefix: `messaging.rabbitmq`.

### 8.3 AMQP 1.0 and ActiveMQ

- `fe2o3_amqp::{Connection, Session, Sender, Receiver}`.
- Connection: `Connection::builder().container_id(...).open(url).await`; links via
  `Sender::attach(&mut session, link_name, target_address)` and
  `Receiver::attach(&mut session, link_name, source_address)`. Because link operations
  take `&mut`, each link lives behind an `Arc<tokio::sync::Mutex<...>>` or a small
  per-link actor; this is documented in the adapter.
- Publish: binary body, `application_properties` from `MessageHeaders`, `content_type`
  from `content-type`; await outcome with timeout; map rejected outcomes to
  `MessageError::Transport`.
- Consume: `receiver.recv::<Vec<u8>>()`, map `application_properties`, restore
  context, `receiver.accept(&delivery)` on `Ok`, `reject` or `release` on `Err`.
- ActiveMQ: `activemq = ["amqp"]` alias; target address configurable (Artemis addresses,
  Classic destination names). No OpenWire implementation.
- Config prefix: `messaging.amqp`.

### 8.4 Apache Pulsar

- `pulsar::{Pulsar, TokioExecutor}` with `Producer::builder` / `Consumer::builder`.
- Publish `pulsar::producer::Message { payload, properties: MessageHeaders map,
  partition_key: envelope.key() }`.
- Consume with `with_subscription(...)` and
  `with_subscription_type(SubType::Exclusive|Shared|Failover|KeyShared)`; `ack()` on
  success, `nack()` on error.
- `default-features = false`; select the Tokio rustls runtime + `compression`;
  `protobuf-src` builds `protoc`. The `telemetry` feature is deliberately **not**
  enabled: in `pulsar 6.9.1` its tracing wrappers caused a stack overflow on default
  2 MiB Tokio worker stacks in debug builds; disabling it made the same test pass.
- Config prefix: `messaging.pulsar`.

### 8.5 IBM MQ

- `mqi` with `dlopen2` and no default `link` feature: builds without IBM MQ installed;
  at runtime the IBM MQ client library must be discoverable
  (`MQ_HOME`/`LD_LIBRARY_PATH`/`DYLD_LIBRARY_PATH`). Optional `ibm-mq-link` feature
  for compile-time linking.
- MQI is synchronous; every MQI call runs in `tokio::task::spawn_blocking`. Respect
  `mqi`'s connection threading marker (`ThreadNone`/`ThreadNoBlock`/`ThreadBlock`) with a
  dedicated worker/actor owning the `Connection`; do not share a connection across
  threads casually.
- Publish via `Object::put_message` / `Connection::put_message`; map `MessageHeaders`
  to `mqi::Properties` and payload bytes to message data.
- Consume via `Object::get_data` with wait/timeout and `Properties`; `MQGMO_SYNCPOINT` +
  `Syncpoint::commit` on success, `Syncpoint::backout` on handler failure.
- Destination mapping: `destination-type = "queue"` (default) maps `envelope.topic()`
  to an MQ queue name. `"topic"` is deferred in v1: `from_config` fails fast with a
  named configuration error until managed topic subscriptions are implemented.
- The IBM MQ client library is loaded at runtime with `dlopen2`; this is the single
  `unsafe` call in the crate, localized under `#[allow(unsafe_code)]` (the crate uses
  `#![deny(unsafe_code)]`).
- Config prefix: `messaging.ibm-mq`.

---

## 9. Security enforcement in adapters

Every adapter calls one shared helper before publishing and after receiving:

```rust
/// Strip the credential header from an outbound envelope before it reaches the broker.
pub(crate) fn strip_credential_header(headers: &mut MessageHeaders) {
    headers.remove(rust_boot_core::context::AUTHORIZATION_HEADER);
}

/// Strip the credential header from inbound headers exposed to handlers.
pub(crate) fn sanitize_inbound_headers(headers: &mut MessageHeaders) {
    headers.remove(rust_boot_core::context::AUTHORIZATION_HEADER);
}
```

Contract:

1. `publish_headers` never emits `AUTHORIZATION_HEADER`, regardless of
   `context.propagation.headers`.
2. `MessageTransport::send` strips it even if the caller inserted it manually through
   `MessageEnvelope::headers_mut()`.
3. Inbound extraction goes through `consume_context` (the `NoCredential` view), and
   `MessageEnvelope::headers()` exposed to the handler no longer contains that key.
4. `LoopbackBus` keeps its existing behaviour and tests unchanged.

---

## 10. Testing specification

1. **Unit tests (no Docker, default `cargo test --workspace`):**
   - Config parsing: defaults, kebab-case, `deny_unknown_fields`, validation errors for
     each prefix; `MessagingProvider` parsing and `feature()` mapping.
   - Pure mapping: `MessageEnvelope` ↔ Kafka record headers / RabbitMQ `FieldTable` /
     AMQP application properties / Pulsar properties / MQ properties; key round trip;
     content-type round trip; non-UTF-8 payload passthrough where the broker allows it.
   - Security: stamped headers contain correlation/trace/tenant and never
     `authorization`; `send` strips a manually inserted `authorization`; inbound
     `consume_context` hides forged `authorization`; content-type survives.
   - Error mapping for representative broker error strings.
   - Capabilities: each adapter returns plausible flags; the conformance suite verifies
     them.
   - Retry/DLQ over an in-memory fake transport: `Ok` acks once; `Err` retries up to
     `max_attempts` with backoff; exhausted attempts reach the DLQ with
     `x-original-topic`, `x-delivery-attempts`, `x-dead-letter-reason`; manual
     `ack`/`nack`/`reject` settle exactly once.
   - `transport_from_config`: selects each compiled-in provider; a non-compiled provider
     returns `MessageError::Config` naming the Cargo feature.
   - Existing `LoopbackBus` tests unchanged.
2. **Shared conformance suite:**
   - `tests/common/mod.rs` implements `run_conformance(spec, make_transport)`, asserting
     round trip, headers/content-type/key, `Authorization` stripping, context
     restoration, manual `ack()`, manual `nack(true)` redelivery then `ack()`,
     `RetryPolicy` (fail once, succeed on second attempt), `DeadLetterPolicy` with the
     three DLQ reason headers, and `Subscription::close()` stopping consumption.
   - Every provider test uses this suite; `testcontainers = "0.29"` is a dev-dependency
     (no effect on the default library build).
3. **Integration tests (env-gated; Kafka, RabbitMQ, AMQP/ActiveMQ and Pulsar implemented):**
   - `tests/it_kafka.rs` — `apache/kafka:3.9.0` on host port `19092` (override
     `RUST_BOOT_MESSAGING_IT_KAFKA_PORT`), advertised as
     `PLAINTEXT://localhost:<port>,CONTROLLER://localhost:9093` (override image with
     `RUST_BOOT_MESSAGING_IT_KAFKA_IMAGE`).
   - `tests/it_rabbitmq.rs` — `rabbitmq:4`, dynamic host port → 5672, default exchange
     `""`, `declare-topology: true`, queue = topic.
   - `tests/it_amqp.rs` — `apache/activemq-artemis:2.44.0` (AMQP 1.0 listener on 5672,
     credentials `artemis`/`artemis`), dynamic host port.
   - `tests/it_pulsar.rs` — `apachepulsar/pulsar:4.0.5` (`bin/pulsar standalone`),
     dynamic host port → 6650; waits for `Created namespace public/default` to avoid the
     startup race where the broker is ready but the default namespace is created moments
     later.
   - Commands:
     ```sh
     # one provider
     RUST_BOOT_MESSAGING_IT=1 cargo test -p rust-boot-messaging \
       --features integration-tests,kafka --test it_kafka -- --nocapture

     # all implemented providers
     RUST_BOOT_MESSAGING_IT=1 cargo test -p rust-boot-messaging \
       --features integration-tests,kafka,rabbitmq,amqp,pulsar --tests -- --nocapture
     ```
     Without `RUST_BOOT_MESSAGING_IT=1` every integration test returns immediately and
     passes. Optional `RUST_BOOT_MESSAGING_IT_PROVIDERS=kafka,rabbitmq` filters providers
     (comma-separated).
   - IBM MQ remains pending: `icr.io/ibm-messaging/mq` (license acceptance env) plus the
     host IBM MQ client library for `dlopen2`.
4. **CI:**
   - Add feature checks in `ci.sh`: `-p rust-boot-messaging --features kafka`,
     `--features rabbitmq`, `--features amqp`, `--features pulsar`,
     `--features ibm-mq`; install `cmake`, `libssl-dev`, `protobuf-compiler` (or enable
     `pulsar/protobuf-src`).
   - MSRV job must check the feature matrix too, not only the default workspace build
     (`ci.sh` currently runs `cargo check --workspace --all-targets`).

---

## 11. Build prerequisites and MSRV

- Workspace MSRV: `1.99` (`Cargo.toml`); chosen crates declare 1.74 (`rdkafka`), 1.89
  (`schema_registry_converter` 6.0.0), 1.91 (`lapin`), 1.85 (`fe2o3-amqp`), 1.95 (`mqi`);
  `pulsar` 6.9.1 declares no MSRV and must be checked explicitly on 1.99.
- Native prerequisites: OpenSSL build toolchain (and `make`) for `rdkafka` with
  `ssl-vendored`; cmake for `pulsar`'s `protobuf-src` (or a working `protoc` if
  `protobuf-src` is removed); the IBM MQ client library at runtime for `ibm-mq`.

---

## 12. Open items (post-implementation)

- Real-broker integration tests are env-gated (`RUST_BOOT_MESSAGING_IT=1`) and not yet
  wired into the default test run. Kafka, RabbitMQ, AMQP 1.0/ActiveMQ and Pulsar are
  implemented; IBM MQ is pending.
- IBM MQ topic destinations (`destination-type: topic`) are deferred; queue destinations
  are implemented.
- `rdkafka` TLS feature split (`kafka` vs `kafka-tls`) can be revisited if build time
  becomes a problem.
- `messaging.consumer` common defaults are implemented in `ConsumerConfig`; passing
  `ConsumeOptions` programmatically always works.
- Confluent Schema Registry helper is implemented as `schema_registry::build_settings`
  (feature `kafka-schema-registry`); payload encoding/decoding is application-level.
