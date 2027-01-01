# rust-boot High-Level Design — Messaging

**Purpose:** Define the messaging subsystem of rust-boot: a provider-neutral programming
model for producers and consumers, the provider SPI, the capabilities that vary between
brokers, acknowledgement/retry/dead-letter semantics, and the configuration and security
rules that every broker adapter must preserve. It specifies *what* the subsystem promises
and *what stays out of scope*; the concrete Rust types and per-broker mappings are in
`docs/lld/12-rust-boot-messaging.md`.

**Feeds into:** `docs/lld/12-rust-boot-messaging.md` (types, config, per-broker mapping),
`docs/lld/08-rust-boot-observability.md` §4 (carrier binding + spans),
`docs/hld/04-context-propagation.md` §7 (event propagation rules),
`docs/lld/02-rust-boot-autoconfigure.md` (why no messaging auto-configuration module in v1),
`docs/lld/06-mapping-table.md` (Spring mapping).

**Assumes:** ADR-0031 (the binding decision), ADR-0001 (starter = feature group),
ADR-0006/0012/0016 (context propagation), ADR-0008 (`TypeId`-only DI), ADR-0019
(trait-object DI seam), ADR-0028 (boundary crate + Cargo-feature-selected providers),
ADR-0030 (one boundary crate, synchronous build + async connection constraints).

**Status:** accepted and implemented behind Cargo features (2026-12-25). The default
build still ships only the v1 contract (`MessageHeaders`, `MessageEnvelope`,
`MessageHandler`, propagation helpers, `LoopbackBus`); broker adapters are in
`rust-boot-messaging` behind the `kafka`, `rabbitmq`, `amqp`, `activemq`, `pulsar`,
`ibm-mq` and `kafka-schema-registry` features. Real-broker integration tests are
env-gated.

---

## 1. Goals and non-goals

### 1.1 Goals

| # | Goal | What it means in practice |
|---|---|---|
| G1 | **Common programming model** | Application code publishes and handles messages through `MessageEnvelope` / `MessageHandler` / `MessageTransport` without knowing whether the broker is Kafka, RabbitMQ, AMQP 1.0, ActiveMQ, Pulsar, IBM MQ or the in-process `LoopbackBus`. |
| G2 | **Provider abstraction** | Each broker is an adapter module behind a Cargo feature that implements the same `MessageTransport` SPI and hides vendor client APIs. |
| G3 | **Configuration-driven provider selection** | `MessagingProvider` + `transport_from_config(&Config)` select the adapter from `messaging.provider`; no broker is auto-registered in v1. |
| G4 | **Common cross-cutting concerns** | Header/payload mapping, context propagation, security stripping, error mapping, retry, dead-lettering and observability live in the shared layer and apply uniformly. |
| G5 | **Provider-specific capabilities** | `capabilities()` advertises what a broker/adapter supports; vendor operations remain available on concrete adapter types via `as_any()`. Nothing important (partitioning, consumer groups, acknowledgements, Pulsar subscription types) is hidden by the facade. |
| G6 | **No protocol implementation** | rust-boot never implements a broker protocol; it uses maintained Rust clients behind adapters. |
| G7 | **No breaking change to v1** | The default build and the existing `LoopbackBus` tests/API stay unchanged. |

### 1.2 Non-goals (v1)

| Non-goal | Reason / where it lives instead |
|---|---|
| Implementing Kafka/AMQP/Pulsar/MQ protocols | ADR-0031 §2: wrapper-only adapters over `rdkafka`, `lapin`, `fe2o3-amqp`, `pulsar`, `mqi`. |
| A `rust-boot-messaging-core` crate or per-provider crates | ADR-0031 §1: one boundary crate, provider modules behind features, as in ADR-0028/0030. |
| Transactional messaging spanning a database and a broker | Use the transactional outbox pattern; broker transactions remain a capability flag / future work. |
| Mandatory serialization framework (Protobuf/Avro) | JSON + raw bytes in the base crate; Confluent Schema Registry is the optional `kafka-schema-registry` feature. |
| Auto-registration of a broker in `AppContext::build()` | `AutoConfigureFn` is synchronous; connections are async. Explicit construction in `main`/`builder_with`; see §6. |
| Broker administration/topology management | Optional declaration flags for tests (RabbitMQ), otherwise external ops tooling. |
| Exactly-once delivery guarantee | At-least-once is the documented default; handlers must be idempotent. |
| IBM MQ topic destinations (`destination-type: topic`) | v1 adapts queue destinations only; topic destinations need IBM MQ managed subscriptions and fail fast with a config error. |

---

## 2. Architecture

```mermaid
flowchart TD
    App["Application code<br/>services · handlers · domain events"]
    API["rust-boot-messaging<br/>public API + programming model"]
    Prop["Propagation (existing)<br/>publish_headers / consume_context"]
    Sec["Security stripping<br/>no Authorization outbound/inbound"]
    SPI["Provider SPI<br/>MessageTransport · MessagingCapabilities<br/>Acknowledger · DeliveryHandler"]
    Rel["Reliability<br/>RetryPolicy · DeadLetterPolicy<br/>AcknowledgementMode"]
    Obs["Observability<br/>tracing spans per publish/delivery"]
    Cfg["Configuration<br/>messaging.provider + messaging.&lt;broker&gt;.*"]
    Sel["transport_from_config(&Config)<br/>explicit selection, no auto-registration"]

    App --> API
    API --> Prop
    API --> Sec
    API --> SPI
    API --> Rel
    API --> Obs
    App --> Sel
    Cfg --> Sel
    Sel --> SPI

    SPI --> K["KafkaTransport<br/>rdkafka · feature kafka"]
    SPI --> R["RabbitMqTransport<br/>lapin · feature rabbitmq"]
    SPI --> A["AmqpTransport<br/>fe2o3-amqp · feature amqp"]
    SPI --> P["PulsarTransport<br/>pulsar · feature pulsar"]
    SPI --> M["IbmMqTransport<br/>mqi · feature ibm-mq"]

    K --> BK["Apache Kafka / Confluent Cloud"]
    R --> BR["RabbitMQ"]
    A --> BA["AMQP 1.0 broker / ActiveMQ"]
    P --> BP["Apache Pulsar"]
    M --> BM["IBM MQ"]
```

There are three layers, and the boundaries between them are intentional:

| Layer | Owner | What it defines |
|---|---|---|
| **Messaging API** | `rust-boot-messaging` public surface | What application developers use: `MessageEnvelope`, `MessageHeaders`, `MessageHandler`, `DeliveryHandler`, `ConsumeOptions`, `Subscription`, `MessageTransportExt`, `transport_from_config`. |
| **Messaging SPI** | `rust-boot-messaging` provider types | What adapters implement: `MessageTransport`, `MessagingCapabilities`, `Acknowledger`, `ReceivedMessage`, `DeliveryMetadata`. |
| **Provider extensions** | Concrete adapter structs (`KafkaTransport`, …) | Broker-specific operations not expressible in the common model, reached through `MessageTransport::as_any()`. |

### 2.1 Crate boundary and dependency direction

```mermaid
flowchart TD
    boot["rust-boot-framework"] --> messaging["rust-boot-messaging"]
    messaging --> core["rust-boot-core"]
    messaging -. feature kafka .-> rdkafka["rdkafka"]
    messaging -. feature rabbitmq .-> lapin["lapin"]
    messaging -. feature amqp .-> fe2o3["fe2o3-amqp"]
    messaging -. feature pulsar .-> pulsar["pulsar"]
    messaging -. feature ibm-mq .-> mqi["mqi"]
```

- `rust-boot-messaging` is the boundary crate. It depends only on `rust-boot-core`,
  `serde`, `serde_json`, `thiserror`, `tracing` and (feature-gated) the broker clients.
- `rust-boot-core` never depends on any broker client.
- `rust-boot-framework` owns the umbrella feature taxonomy: `messaging` plus
  `messaging-{kafka,confluent-kafka,amqp,activemq,rabbitmq,pulsar,ibm-mq}`.
- `rust-boot-autoconfigure` gains no messaging module in v1 (see §6).

---

## 3. Programming model

### 3.1 Message shape

The canonical message is the existing `MessageEnvelope`:

- `topic: String` — topic/queue/routing destination (adapters map it per broker);
- `headers: MessageHeaders` — owned, case-insensitive, canonicalised key map;
  `content-type` is carried as a header (`CONTENT_TYPE_HEADER`);
- `payload: Vec<u8>` — raw bytes; JSON helpers (`MessageEnvelope::json`,
  `payload_json<T>`) stamp/read `content-type: application/json`;
- `key: Option<Vec<u8>>` — **new** optional broker key for Kafka/Pulsar partitioning
  and AMQP message-id/routing;
- `from_parts(topic, headers, payload)` — **new** constructor for inbound adapters.

No second `Message` type is introduced. The existing `MessageEnvelope` already has the
right shape (deliberately transport-shaped rather than Kafka-shaped), and renaming it
would break v1 users.

### 3.2 Sending

`MessageTransport::send(&MessageEnvelope)` publishes a fully prepared envelope and
returns after the broker acknowledges the publish. The `Authorization` header is
stripped before it reaches the broker (see §5).

For ergonomics, `MessageTransportExt` offers:

- `emit(topic, payload)` — stamps ambient context like `LoopbackBus::emit`;
- `emit_json(topic, body)` — serializes JSON and stamps `content-type`;
- `emit_with(topic, payload, context)` — stamps an explicit `RequestContext`.

### 3.3 Consuming

Two modes, both implemented by every adapter:

| Mode | Handler contract | Acknowledgement | Use when |
|---|---|---|---|
| **Automatic** (default) | `MessageHandler::handle(&MessageEnvelope) -> Result<(), MessageError>` | `Ok` → ack/commit; `Err` → retry/nack/DLQ per policy | Ordinary handlers; the delivery lifecycle is framework-owned. |
| **Manual** | `DeliveryHandler::handle(ReceivedMessage) -> Result<(), MessageError>` | Handler calls `ack()`, `nack(requeue)`, `reject()` on the delivery handle | The handler needs to acknowledge after a later async step, or wants explicit control. |

`ReceivedMessage` carries the `MessageEnvelope`, `DeliveryMetadata` (message id,
partition, offset, redelivered) and an `Arc<dyn Acknowledger>`.

The consumer context is installed around each handler with `with_context` after
`consume_context` restores it from headers; a forged `authorization` header is hidden by
the no-credential carrier view (HLD-04 §7).

### 3.4 Subscription lifecycle

`consume` / `consume_with` start the consumer loop and return a `Subscription`.
`Subscription::close()` stops the loop, drains in-flight deliveries and acknowledges
them cleanly. Dropping a subscription without `close` must not leak broker resources
beyond what the client library handles; `close` is the explicit shutdown path.

---

## 4. Capabilities and provider-specific features

Brokers differ in semantics. The model does **not** pretend they are identical; it
exposes a capability record and keeps vendor features reachable:

| Capability | Kafka | RabbitMQ (AMQP 0-9-1) | AMQP 1.0 / ActiveMQ | Pulsar | IBM MQ |
|---|---|---|---|---|---|
| Consumer groups | Yes (group offset) | Competing consumers on a queue | Competing consumers on a queue | Yes (subscriptions) | Queue-based / MQ shared queues |
| Partitioning | Yes (record key) | No (queue-based; routing keys) | No (address-based) | Yes (partition key) | No (queue-based) |
| Manual acknowledgement | Offset commit | `basic_ack` | `Receiver::accept` | `consumer.ack` | Syncpoint commit |
| Ordering | Per partition | Per queue/consumer | Per link/queue | Per partition/key | Per queue |
| Dead-letter | Application/producer-side topic | Broker DLX or framework DLQ | Link/broker DLQ or framework DLQ | Broker DLQ or framework DLQ | Backout queue or framework DLQ |
| Transactions | Producer transactions (future) | AMQP transactions (future) | Not v1 | Yes (future) | Syncpoint |

`MessagingCapabilities` reports the adapter's ceiling; `ordering` for Kafka is
per-partition, and `dead_letter` is `false` at broker level for Kafka even though the
adapter can publish to a dead-letter topic. Capability flags are asserted against
observed behaviour by the conformance suite.

Provider-specific operations stay on the concrete adapter type:

```rust
let kafka = transport
    .as_any()
    .downcast_ref::<KafkaTransport>()
    .ok_or_else(|| MessageError::Config(/* wrong provider */))?;

kafka.send_to_partition("orders", 3, &envelope).await?;
```

Examples: Kafka partition targeting and extra librdkafka settings; Pulsar subscription
types (`Exclusive`/`Shared`/`Failover`/`KeyShared`); RabbitMQ exchange/routing-key
publishing; IBM MQ queue operations (topic destinations are deferred in v1).

---

## 5. Security and propagation

Inherited from HLD-04 §7 and enforced structurally, not by configuration:

- **Outbound:** `publish_headers` takes no credential argument and strips
  `authorization` from stamped headers regardless of `context.propagation.headers`.
  Every adapter's `send` also strips `authorization` from the envelope immediately
  before publication, because `MessageEnvelope::headers_mut()` is public and a caller
  could otherwise insert it manually.
- **Inbound:** `consume_context` extracts through the `NoCredential` carrier view, so
  a forged `authorization` header cannot mint a `SecurityContext`. Adapters also strip
  that key from the headers exposed to handlers.
- **What travels:** correlation id, W3C `traceparent`, and explicitly whitelisted
  attributes (e.g. tenant id). Values are otherwise carried verbatim.
- **Diagnostics:** each publish/delivery creates a `tracing` span with
  `messaging.system`, `messaging.destination`, `messaging.operation`,
  `messaging.message.id`, optional partition/offset, and `outcome`.

---

## 6. Configuration and provider selection

All broker configs are plain serde structs extracted with `Config::extract_prefix` and
kebab-case field naming, under `messaging.<broker>.*`:

| Provider | Config prefix | Feature | Key fields |
|---|---|---|---|
| Kafka / Confluent | `messaging.kafka` | `kafka` | `brokers`, `group-id`, `client-id`, `security-protocol`, `sasl-*`, `auto-offset-reset`, `extra` |
| RabbitMQ | `messaging.rabbitmq` | `rabbitmq` | `uri`, `exchange`, `exchange-kind`, `durable`, `prefetch-count`, `requeue-on-error`, `declare-topology` |
| AMQP 1.0 / ActiveMQ | `messaging.amqp` | `amqp` (`activemq` alias) | `url`, `container-id`, `link-prefix`/`address-prefix`, `credit`, `settle-on-error` |
| Apache Pulsar | `messaging.pulsar` | `pulsar` | `service-url`, auth settings, `subscription`, `subscription-type`, `consumer-name` |
| IBM MQ | `messaging.ibm-mq` | `ibm-mq` | `connection-name`, `channel`, `queue-manager`, `username`, `password`, `destination-type`, `wait-ms` |

A shared optional `messaging.consumer` section supplies `ConsumeOptions` defaults
(`acknowledgement-mode`, `concurrency`, `retry`, `dead-letter-destination`); brokers'
own sections hold only connection/topology settings.

`messaging.provider` selects the adapter for `transport_from_config(&config)`:

```yaml
messaging:
  provider: kafka
  kafka:
    brokers: ["localhost:9092"]
    group-id: rust-boot-app
    client-id: rust-boot-app
    security-protocol: sasl_ssl
    sasl-mechanism: PLAIN
    sasl-username: ...
    sasl-password: ...
    auto-offset-reset: earliest
```

Two construction styles, both explicit:

1. **Typed:** `KafkaTransport::from_config(&config).await?` — no runtime dispatch, direct
   access to provider extensions.
2. **Config-driven:** `transport_from_config(&config).await?` — reads
   `messaging.provider`, returns `Arc<dyn MessageTransport>`, and fails with a
   `MessageError::Config` naming the required `messaging-<provider>` Cargo feature when
   that provider was not compiled in.

**No auto-registration in v1.** `AutoConfigureFn` is synchronous and may only default
sync-constructible values; connecting a broker is async. In addition, silently
registering a broker (or an in-memory substitute) without an explicit application choice
would be a bug. Applications register the transport in `main`/`builder_with` if they
want it injectable (as a concrete leaf or through `register_dyn`). A future
`rust-boot-autoconfigure` messaging module would require an async lifecycle or lazy
connection design and is a separate decision.

---

## 7. Delivery semantics, retry and dead letters

- **Delivery guarantee:** at-least-once. A handler may see a message again after a
  broker redelivery, a retry, or a crash before ack/commit; handlers should be
  idempotent (dedupe by `DeliveryMetadata::message_id` or a business key).
- **Automatic mode:** handler `Ok` acknowledges/commits; handler `Err` consumes one
  attempt. `RetryPolicy` controls attempts and exponential backoff; when attempts are
  exhausted the message goes to `DeadLetterPolicy::destination` (if configured) with
  `x-original-topic`, `x-delivery-attempts` and `x-dead-letter-reason` headers, or is
  rejected/dropped per configuration.
- **Provider redelivery mapping:** RabbitMQ `basic_nack(requeue=true)`, Pulsar
  `nack()`, Kafka no offset commit + seek/backoff or retry topic, AMQP 1.0
  `release`/`reject`, IBM MQ backout/rollback.
- **Kafka caveat:** Kafka has no broker-managed retry or DLQ. The adapter retries
  in-place before committing the offset and publishes to a dead-letter topic itself.
  Do not also configure a broker-side retry/DLQ mechanism for the same topic.
- **Manual mode:** the handler decides when to ack/nack/reject; the retry/DLQ policy
  applies only to messages the handler nacks/returns errors for (per adapter contract).
- **Concurrency:** `ConsumeOptions::concurrency` (default 1) controls parallel handler
  execution or parallel consumer loops, depending on the broker's model.

---

## 8. Supported providers and feature taxonomy

| Feature | Adapter crate | Broker(s) | Transport type |
|---|---|---|---|
| `kafka` | `rdkafka` 0.40 | Apache Kafka | `KafkaTransport` |
| `confluent-kafka` (= `kafka`) | `rdkafka` 0.40 | Confluent Cloud / Confluent Platform | `KafkaTransport` |
| `kafka-schema-registry` (= `kafka`) | `schema_registry_converter` 6.0 (exact pin) | Confluent Schema Registry (optional framing) | helper over `KafkaTransport` |
| `rabbitmq` | `lapin` 4.13 | RabbitMQ (AMQP 0-9-1) | `RabbitMqTransport` |
| `amqp` | `fe2o3-amqp` 0.18 | Any AMQP 1.0 broker | `AmqpTransport` |
| `activemq` (= `amqp`) | `fe2o3-amqp` 0.18 | ActiveMQ Classic / Artemis (AMQP 1.0) | `AmqpTransport` |
| `pulsar` | `pulsar` 6.9 | Apache Pulsar | `PulsarTransport` |
| `ibm-mq` | `mqi` 0.4 | IBM MQ (via `dlopen2` at runtime) | `IbmMqTransport` |

Umbrella features in `rust-boot-framework`: `messaging` (base crate) plus
`messaging-kafka`, `messaging-confluent-kafka`, `messaging-kafka-schema-registry`,
`messaging-amqp`, `messaging-activemq`, `messaging-rabbitmq`,
`messaging-pulsar`, `messaging-ibm-mq`. `docs.rs` does not enable all features for this crate because
native build dependencies would make the documentation build fragile.

---

## 9. Testing strategy

1. **Unit tests (no broker, default `cargo test --workspace`):** config parsing/defaults/
   strictness, pure header↔broker mappings, propagation + `send` authorization strip,
   error mapping, capabilities, retry/DLQ over an in-memory fake transport.
2. **Shared conformance suite:** one async function asserting round trip, header and
   content-type preservation, ack/no-redelivery, retry/DLQ, manual ack/nack/reject,
   `Subscription::close()`, and capability consistency. Runs against `LoopbackBus`
   always, and against each Docker-backed adapter when enabled.
3. **Integration tests (env-gated, `RUST_BOOT_MESSAGING_IT=1`):** `tests/common` runs the
   shared conformance suite against real containers: Kafka (`apache/kafka:3.9.0`),
   RabbitMQ (`rabbitmq:4`), AMQP 1.0/ActiveMQ (`apache/activemq-artemis:2.44.0`) and
   Pulsar (`apachepulsar/pulsar:4.0.5`). Each verifies round trip, headers/key/content
   type, `authorization` stripping, context restoration, manual ack,
   nack/redelivery, retry, dead-lettering and `Subscription::close()`. IBM MQ
   integration is pending (requires the IBM MQ client library for `dlopen2`).
4. **CI:** feature checks for every adapter in a job with `cmake`, `libssl-dev` and
   `protobuf-compiler` (or `pulsar/protobuf-src`), plus an MSRV feature check on 1.99.
5. **Docs/ADR:** ADR-0031 records the decisions; this HLD and LLD-12 record the design;
   HLD-04 §7 and LLD-08 §4 cross-reference them; `progress-plan.md` tracks the
   implementation increment.

---

## 10. Deferred / open items

- Confluent Schema Registry first-pass inclusion (recommended: optional feature, not
  first pass).
- Batching, broker transactions, idempotent producer/consumer modes.
- Actuator health indicator for broker connectivity.
- Async auto-configuration for brokers (if ever added).
- Integration test Docker matrix in CI.
