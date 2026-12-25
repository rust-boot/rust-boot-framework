# 0006. Request context & cross-boundary propagation

- **Status:** accepted
- **Date:** 2026-11-21

## Context

A request enters with headers (`Authorization`, `X-Correlation-ID`, W3C
`traceparent`) that must flow through business logic into logs, and onward to
downstream HTTP/Kafka calls — without forcing every method to thread them as
parameters. Spring answers this with `RequestContextHolder`, MDC, and
`RestTemplate`/`WebClient` interceptors. Rust has no thread-local ambient request
state (tokio tasks move across threads) and no reflection.

A request enters with headers (`Authorization`, `X-Correlation-ID`, W3C
`traceparent`) that must flow through business logic into logs, and onward to
downstream HTTP/Kafka calls — without forcing every method to thread them as
parameters. This ADR adopts a first-class context-propagation capability and
fixes the crate boundaries. The HLD previously had no per-request context at all
— "context" meant the DI container (`AppContext`).

## Decision

**Introduce a first-class request-context & propagation capability in
`rust-boot-core`, with three cleanly separated concepts, and split observability,
HTTP client, security, and messaging into their own crates.**

### 1. Three-way separation (do not merge into one giant object)

- **Request context** — immutable data associated with the current operation.
- **Context propagation** — transferring relevant context across execution
  boundaries (HTTP, Kafka, background tasks).
- **Observability context** — tracing, logging, and correlation IDs.

### 2. `RequestContext` lives in `rust-boot-core`, protocol-independent

```text
// conceptual (not final types) — core must NOT depend on HTTP types
RequestContext { id, metadata: ContextMetadata, attributes: ContextAttributes }
ContextMetadata { correlation_id, trace_id: Option, span_id: Option }
SecurityContext { authorization: Option<SecretString> }   // credentials typed & separate
```

- Credentials are a **typed `SecurityContext`** (`SecretString`), never loose
  string attributes; application metadata is a `HashMap`-backed attribute bag.
- Core exposes the **protocol-independent carrier contract** so HTTP and Kafka
  share one propagation model:
  ```text
  trait ContextPropagator { fn inject(ctx, &mut dyn ContextCarrier); fn extract(&dyn ContextCarrier) -> Result<RequestContext>; }
  trait ContextCarrier { fn get(&self, k) -> Option<&str>; fn set(&mut self, k, v); }
  ```

### 3. Context access: both mechanisms

- **Explicit passing** (`Arc<RequestContext>` parameter) is the primary,
  predictable path for core/framework APIs.
- **Task-local ergonomics** (`with_context` / `current_context()`) for
  application code, Spring-DX convenience.
- **Task-local does not survive `tokio::spawn`** — the framework provides
  `BootTask::spawn` to capture and restore context in child tasks. This is the
  *same* task-local primitive the experimental `#[transactional]` macro needs
  (ADR-0002): one shared "current execution context" carries both `RequestContext`
  and the ambient transaction executor.

### 4. Configurable propagation policy — secure by default

- `context.propagation.headers` = whitelist (e.g. `x-correlation-id`,
  `x-tenant-id`); nothing is forwarded unless listed.
- **Authorization** is forwarded **only** to `allowed-hosts`; token exchange is
  the alternative for cross-service calls.
- **Never log `Authorization`; no credentials in tracing baggage; redact
  sensitive headers in errors; never propagate cookies by default.**
- Trace context (W3C) always propagates when tracing is enabled.

### 5. Observability integrates, does not duplicate

- Use `tracing` + `tracing-subscriber` + `tracing-opentelemetry` + `opentelemetry`
  (W3C propagation). No bespoke tracing system.
- Every incoming request gets a span with fields: correlation_id, trace_id,
  span_id, http.method, path, service name.
- Trace IDs come **from the active OpenTelemetry trace**, not a parallel store.

### 6. Crate boundaries (the structural decisions)

| Crate | Responsibility | Status |
|---|---|---|
| `rust-boot-core` | `RequestContext`, `SecurityContext`, carrier/propagator contracts, task-local scope, `BootTask` | foundational |
| `rust-boot-web` | server only: extract incoming headers → context | existing |
| `rust-boot-http-client` | **outbound** client; inject context per propagation policy | **new, separate from web** |
| `rust-boot-observability` | tracing, logging, OTel; correlation-ID attachment | **new, separate from actuator** |
| `rust-boot-actuator` | endpoints only (health/metrics/info/env/beans) | narrowed |
| `rust-boot-security` | `SecurityContext`, auth extractors, method-level guard points | **new** |
| `rust-boot-messaging` | Kafka propagation via `ContextCarrier` | **new** — v1 ships the carrier binding + a dummy loopback transport (increment 12); **no broker**, which still requires its own ADR |

## Consequences

**Easier:**
- Developers write plain business logic; correlation/auth/tracing flow without
  plumbing every call.
- One propagation model serves HTTP, Kafka, and background jobs via the carrier
  contract.
- Clean security posture by default (whitelist + allow-listed auth + redaction).

**Harder / trade-offs:**
- Task-local ergonomics carry the same async-escape hazards as ADR-0002; the
  shared primitive must enforce the panic-on-escape/`BootTask::spawn` contract.
- Two access styles coexist (explicit + ambient); docs must present explicit as
  default and ambient as convenience.
- 4 new crates increase workspace surface; messaging is a placeholder that must
  not silently become "real" without an ADR.

**Implementation note (Increment 12, 2026-11-28):** `rust-boot-messaging` shipped
the **contract half** — `MessageHeaders: ContextCarrier`, `MessageEnvelope`,
`MessageHandler`, `publish_headers`/`consume_context`, and `LoopbackBus` as an
explicitly-dummy in-process transport. That guard is honored as written: there is
still **no broker**, and adding one is an ADR event. The binding also closed a gap
this ADR implied but did not state: the "never propagate Authorization" rule must
hold on the **consume** side too, since a message (unlike a request) can be forged
by any producer — `consume_context` therefore extracts through a no-credential
carrier view. See HLD-04 §7.
**Update (2026-12-25):** the broker-adapter ADR this note gated is now
**ADR-0031** (`docs/decisions/0031-messaging-broker-adapters.md`, proposed):
wrapper-only `MessageTransport` adapters behind Cargo features, with the
credential rule preserved on `send` and on inbound headers. See HLD-06 and LLD-12.

**Risks / follow-ups:**
- **ADR-0001 boundary guard:** `RequestContext` is *request-scoped runtime data*,
  not compile-time wiring; it must not regrow the thin runtime registry into a
  runtime container. Reaffirmed here.
- Define the exact `ContextCarrier`/`SecretString` types and the task-local
  primitive in the LLD (`lld/01-rust-boot-core.md`, `lld/03-rust-boot-web.md`).
- Decide the propagation-policy defaults in the HLD and expose them as config.

## Related

- Extends ADR-0002 (shared task-local primitive) and ADR-0005 (axum/tower
  middleware extraction point).
- Materialized as `hld/04-context-propagation.md`.
- Supersedes: none.
