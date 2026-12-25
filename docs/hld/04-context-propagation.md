# rust-boot High-Level Design — Request Context & Propagation

**Purpose:** Define the per-request context model and how it propagates across
execution boundaries (incoming HTTP → business logic → logging → downstream
HTTP/Kafka → background tasks). This is the missing axis the earlier HLD conflated
with the DI container: `AppContext` is the *compile-time wiring*; `RequestContext`
is the *runtime, request-scoped data* that flows through it. It assumes ADR-0006.

**Feeds into:** `lld/01-rust-boot-core.md` (RequestContext, carrier contract,
task-local primitive), `lld/03-rust-boot-web.md` (context middleware, extractors),
and a new `lld/07-rust-boot-http-client.md` (propagation policy, outbound client).

---

## 1. Three separated concepts

| Concept | Owns | Crate |
|---|---|---|
| **Request context** | immutable data for the current operation (correlation id, tenant, user, security) | `rust-boot-core` |
| **Context propagation** | transferring approved context across boundaries (HTTP, Kafka, tasks) | `rust-boot-core` (contracts) + integrations |
| **Observability context** | tracing spans, logs, correlation IDs | `rust-boot-observability` |

These are **not** one giant object. Tracing owns spans; `RequestContext` owns
application metadata; the HTTP client owns outbound injection. The only coupling
is that `RequestContext` carries the correlation/trace/span *identifiers*, which
observability *reads* — trace IDs come from the active OpenTelemetry trace, never
a parallel tracing system (ADR-0006 §5).

---

## 2. The `RequestContext` model (protocol-independent)

```text
// conceptual — core depends on NO http types
RequestContext {
    id: ContextId,
    metadata: ContextMetadata,      // correlation_id, trace_id?, span_id?
    attributes: ContextAttributes,  // HashMap<String,String> — tenant, user id, etc.
    security: SecurityContext,      // authorization: Option<SecretString>
}
```

- `SecurityContext` is **typed** and separate — credentials never live in the
  free-form attribute bag, so they can be redacted and never accidentally logged.
- `SecretString` wraps secrets with a `Debug` that redacts and no `Display`.
- Attributes are application metadata (tenant id, user id, request id), keyed by
  `ContextKey` constants (no magic strings at call sites).
- The authenticated **principal is not part of `RequestContext`** (ADR-0020). It is
  derived per request after this context is built and stored in request extensions;
  putting it here would propagate an identity outward as a side effect of
  authentication. Outbound identity is an explicit policy decision (ADR-0006).

---

## 3. Context access: explicit + task-local

Two styles, both first-class; explicit is the documented default.

### 3.1 Explicit passing (predictable, testable)

```text
async fn get_user(ctx: Arc<RequestContext>, id: u64) -> Result<User, AppError>
```

Used by core/framework APIs and anywhere testability matters most.

### 3.2 Task-local ergonomics (Spring-DX convenience)

```text
with_context(Arc::new(ctx), next.run(request)).await;   // entered by middleware
let ctx = RequestContext::current();                     // read anywhere in the task
```

### 3.3 Child-task propagation (the hard part)

Task-locals **do not** propagate into `tokio::spawn`. The framework therefore
ships `BootTask::spawn`, which captures the current context (and ambient
executor) and restores it in the child task:

```text
let task = BootTask::spawn(async move { user_service.process().await });
```

This is the **same task-local primitive** the experimental `#[transactional]`
macro needs (ADR-0002): a single "current execution context" carrying both the
`RequestContext` and the ambient transaction executor. Escape from scope (unmanaged
`spawn`/`select!`) triggers panic-on-escape, never silent misbehavior.

---

## 4. Incoming: extracting context

A tower layer (`ContextLayer`) wraps the router and is the single place context
is created:

```text
Request → ContextLayer
             ├─ extract W3C traceparent  → join/create the tracing span
             ├─ extract x-correlation-id → or mint one if absent
             ├─ extract authorization    → SecurityContext
             └─ enter with_context(..) + tracing span scope
           → Router → Response
```

- `RequestContext` is immutable after creation; the response can add correlation
  headers back out if configured (echo the id).
- The `#[controller]`/`#[component]` macro can inject `Arc<RequestContext>` (or a
  `CurrentContext` extractor) into handlers the same way it injects DI components.

---

## 5. Outbound: propagation policy (secure by default)

Nothing is forwarded unless explicitly allowed. Config:

```yaml
context:
  propagation:
    headers:          # whitelist — empty by default
      - x-correlation-id
      - x-tenant-id
    authorization:
      enabled: true
      allowed-hosts:   # only these hosts receive the bearer token
        - account-service.internal
    tracing:
      enabled: true    # W3C traceparent/tracestate always when enabled
```

Hard rules (ADR-0006 §4):

| Rule | Enforcement point |
|---|---|
| Never log `Authorization` | observability redaction (secrets never in spans/baggage) |
| No credentials in tracing baggage | `ContextCarrier` impl for trace |
| Redact sensitive headers in errors | error-mapping layer (HLD-03 §2.1) |
| Never propagate cookies by default | HTTP client (cookies opt-in, never auto) |
| Auth only to `allowed-hosts` | HTTP client policy check before injecting bearer |

---

## 6. The outbound HTTP client (`rust-boot-http-client`)

A `BootHttpClient` wrapping `reqwest`, so developers write:

```text
let response = http_client.get(url).send().await?;   // no manual header plumbing
```

Internally `send` reads `RequestContext::current()`, applies the policy (§5), and
injects correlation-id + authorized bearer + W3C trace headers before executing.

- Separated from `rust-boot-web` (server-only) so non-web apps use it too.
- Auth forwarding prefers **token exchange** over raw bearer where configured;
  forwarding the original token is an explicit, allow-listed choice.

**Transport configuration and named clients (ADR-0026, accepted 2026-12-23).**
`http-client.*` is the single configuration surface for the outbound transport:
total / connect / read timeouts, pool idle timeout and size, TCP keep-alive
(duration, interval, retries), `TCP_NODELAY`, HTTP/2 keep-alive, protocol
selection (`auto|http1|http2`), redirect policy, referer, user agent, and the
framework retry loop. `http-client.clients.<name>.*` defines named clients that
inherit every unset field from the top level:

```yaml
http-client:
  timeout-ms: 5000
  clients:
    payments: { timeout-ms: 1500 }
    inventory: { timeout-ms: 4000 }
```

Because the DI container is TypeId-keyed (ADR-0008), the named clients are one
`HttpClients` registry component (`clients.get("payments")`), not several
`BootHttpClient` beans; the default `BootHttpClient` remains a separate leaf.
A named client is a complete downstream descriptor: base URL, transport
settings, and optional TLS material referenced by file path (ADR-0027).
Proxies and default headers stay programmatic; config can never disable
certificate validation.

**Deadline budget.** The inbound request deadline (`server.request-timeout-ms`,
ADR-0025) must exceed the worst-case downstream budget plus handler overhead:
the sum of sequential downstream timeouts, or the maximum when calls run
concurrently. Example: a 50 s request deadline with a 5 s and a 40 s sequential
call leaves 5 s of headroom. A client timeout should never exceed the inbound
deadline it serves.

---

## 7. Messaging & background jobs

- **`rust-boot-messaging`** ships the **carrier binding and traits** (v1,
  increment 12) and the broker adapter design is specified in HLD-06
  (`docs/hld/06-messaging.md`), LLD-12 and **ADR-0031** (proposed, pending
  review). Shipped today: `MessageHeaders` (a `ContextCarrier` over an owned,
  key-canonicalised map), `MessageEnvelope`, `MessageHandler`, `publish_headers` /
  `consume_context`, and `LoopbackBus` — the *dummy* in-process transport that
  exists so the contract below is executable rather than aspirational. Broker
  adapters (Kafka/Confluent, RabbitMQ, AMQP 1.0/ActiveMQ, Pulsar, IBM MQ) are
  wrapper-only implementations of `MessageTransport` behind Cargo features; no
  broker is implemented in this crate yet.
- Propagate for events: correlation id, trace context, tenant id, operation id.
  **Never** propagate the incoming Authorization token into messages — credentials
  and trace metadata have different rules.
  The rule is **structural in both directions**, not configurable:
  `publish_headers` takes no credential argument, core's inject path never writes
  `Authorization`, **and** the credential header name is stripped on publish
  whatever `context.propagation.headers` whitelists (that whitelist governs
  *attributes*, and core's `extract` copies an inbound header of a whitelisted
  name into attributes — so without the strip, `headers = ["authorization"]`
  would smuggle the caller's bearer to every consumer of a topic for the topic's
  whole retention window). On the consume side extraction runs through a
  no-credential carrier view, because core's `extract` *does* honour an inbound
  `authorization` header (right for HTTP, the caller owns the credential; wrong
  for a message, which any producer can forge). A message therefore cannot mint a
  `SecurityContext` for the code that handles it, and no config setting puts a
  bearer on an event.
- Background jobs capture the context at enqueue time and restore it at execution
  via `BootTask` (§3.3) — `LoopbackBus::emit` stamps headers at the publish call
  and restores them around each handler, which is the same shape a broker adapter
  reuses.

---

## 8. Complete request flow

```mermaid
sequenceDiagram
    participant C as Client
    participant L as ContextLayer
    participant R as Router/Controller
    participant S as Service
    participant H as BootHttpClient
    participant D as Downstream

    C->>L: GET /users/123 (auth, x-correlation-id, traceparent)
    L->>L: extract W3C trace, correlation id, auth → RequestContext
    L->>L: enter with_context() + tracing span
    L->>R: forward
    R->>S: handler → service (context ambient or explicit)
    S->>S: tracing::info! (correlation/trace/span attached)
    S->>H: http_client.get(...)
    H->>H: read RequestContext + apply policy
    H->>D: GET /accounts/123 (x-correlation-id, bearer?, traceparent)
    D-->>H: 200
    H-->>S: response
    R-->>C: 200 (optional correlation id echo)
```

---

## 9. Crate responsibility matrix

| Crate | Responsibility |
|---|---|
| `rust-boot-core` | `RequestContext`, `SecurityContext`, `ContextPropagator`/`ContextCarrier`, task-local scope, `BootTask` |
| `rust-boot-web` | extract incoming headers → context (`ContextLayer`) |
| `rust-boot-http-client` | inject context into outbound requests per policy |
| `rust-boot-observability` | tracing/logging/OTel; correlation-id attachment to spans/logs |
| `rust-boot-actuator` | endpoints only (health/metrics/info/env/components) — depends on observability |
| `rust-boot-security` | `SecurityContext`, auth extractors, authentication (`Principal`/`Authenticator`, JWT/JWKS under features), `CurrentUser` |
| `rust-boot-messaging` | carrier binding for events (shipped, increment 12); broker adapters specified in HLD-06 / LLD-12 / ADR-0031 (proposed) |

---

## Open Questions

1. **`ContextCarrier` vs axum's `HeaderMap`** — whether to implement `ContextCarrier`
   directly for `http::HeaderMap` (preferred) or wrap it, avoiding a per-request
   allocation. *Still open — an LLD implementation detail (`lld/07`).*

Resolved since first draft:

- ~~Task-local primitive shape~~ → **ADR-0009** (`BootTask`, `try_with`, `scope` + `Instrument`).
- ~~Correlation-ID source precedence / header name~~ → **ADR-0012** (configurable `source`: `correlation-id` | `request-id` | `trace-id`).
- ~~Propagation-policy defaults~~ → **ADR-0012** (trace + correlation on; headers empty; auth off; cookies never).
- ~~`SecretString` crate choice~~ → **ADR-0013** (`secrecy` crate).
