# LLD — rust-boot-observability

**Purpose:** Specify the observability pipeline — `tracing` + `tracing-subscriber` + `tracing-opentelemetry` + `opentelemetry` (W3C) — the span-field contract, correlation-source resolution (ADR-0012), redaction rules (ADR-0013), and the messaging crate's carrier binding note. Observability **integrates, does not duplicate** (ADR-0006 §5).

**Feeds from:** HLD-01 §3, HLD-03 §5.1, HLD-04 §1/§5/§7, ADR-0006 §5, ADR-0012, ADR-0013.

**Feeds into:** `lld/03` (trace layer + span fields), `lld/05` (actuator consumes metrics), `lld/07` (trace injection source), `lld/01` (correlation id attachment), `lld/06` (mapping table).

> **Reconciled 2026-11-25 against the shipped Increment 8**
> (`docs/plans/increment-8-observability.md`). Material changes from the
> sketch: the core trace-id fields are **lowercase-hex strings**
> (`RequestContext::trace_id()/span_id()`), not `[u8;16]` newtypes — the
> `From<opentelemetry…>` conversions below are superseded by
> `current_trace_ids` (which emits hex) + `with_trace_ids` (core). OTLP
> ships over **HTTP/reqwest** (no tonic/gRPC), config-gated. Metrics ship as
> a Prometheus **recorder** with method/status labels (paths excluded for
> cardinality); the `metrics_layer()` sketch is replaced by facade calls in
> the web layer. §5 is now a resolved-decisions log.

---

## 1. Pipeline + span-field contract

```rust
// rust-boot-observability/src/init.rs  (shipped)

pub fn init(config: &ObservabilityConfig) -> Result<ObservabilityGuard, ObservabilityError> {
    install_recorder();                    // metrics-exporter-prometheus, OnceLock (D4)
    let provider = build_provider(config)?;// OTLP/HTTP batch iff config.otlp-endpoint (D7)
    // global W3C TraceContextPropagator set here so request_span continuation works
    let otel = tracing_opentelemetry::layer().with_tracer(provider.tracer(&config.service_name));
    let fmt = EnvFilter::try_from_env("RUST_LOG")
        .or_else(|_| EnvFilter::try_new(&config.log_filter)) // → fmt::layer(), or .json()
    ;
    tracing_subscriber::registry().with(fmt_box).with(otel).try_init()?; // install-once
    Ok(ObservabilityGuard { provider })    // Drop best-effort force_flush
}
```

`build_provider` and `init_with` are public so a test/embedder can supply a
provider with an **in-memory exporter** (the deterministic span-assertion
seam used by `tests/`). A provider with **no** `otlp-endpoint` still
produces real W3C ids locally (D7); export is the only thing gated.

The **span-field contract** (ADR-0006 §5): every incoming request span carries these fields:

| Field | Type | Source | Shipped |
|---|---|---|---|
| `correlation_id` | `String` | `RequestContext` correlation (resolved per §2) | ✓ at span creation |
| `trace_id` | `String` (lowercase hex) | active OTel trace id — **never a parallel store** | ✓ via `span.record` once the OTel span is entered |
| `span_id` | `String` (lowercase hex) | active OTel span id | ✓ via `span.record` once the OTel span is entered |
| `http.method` | `String` | request method | ✓ at span creation |
| `path` | `String` | request URI path | ✓ at span creation |
| `service` | `String` | configured service name (`observability.service-name`) | ✓ at span creation |

> **Shipped nuance:** `trace_id`/`span_id` are `tracing::field::Empty` at
> creation and recorded by the web `ContextLayer` **inside** the
> instrumented scope — the OTel ids only exist once the layer adopts the
> span. Declaring-but-not-recording (the first cut) left them blank on the
> log line; the live run caught it (see plan §implementation notes).

```rust
// rust-boot-observability/src/span.rs — canonical span builder (used by lld/03 ContextLayer)
pub struct SpanInputs<'a> { method, path, service, correlation_id }   // ids are NOT inputs

pub fn request_span(carrier: &dyn ContextCarrier, inputs: &SpanInputs) -> tracing::Span {
    let span = tracing::info_span!(
        "http_request",
        correlation_id, http.method, path, service,
        trace_id = tracing::field::Empty, span_id = tracing::field::Empty,
    );
    // W3C parent continued from inbound headers, read THROUGH the core
    // ContextCarrier (ADR-0016: no `http` dep here, no second header type).
    let cx = opentelemetry::global::get_text_map_propagator(|p| p.extract(&CarrierExtractor(carrier)));
    let _ = span.set_parent(cx);          // best-effort; 0.34 returns Result
    span
}

/// Lowercase-hex ids of the active span; (None, None) with no OTel layer.
pub fn current_trace_ids() -> (Option<String>, Option<String>);
```

**Trace id source (ADR-0006 §5):** `RequestContext` trace/span ids are
overwritten by the **active OTel trace** via
`RequestContext::with_trace_ids` (core, added in Increment 8), which the web
layer calls **only when the pipeline answered ids** — so without
`observability::init` the header-extracted values stand, preserving the
Increment 5/6a behaviour. The former `From<opentelemetry::trace::TraceId>`
sketch is moot: the bridge produces hex strings directly, and the
http-client (lld/07) reads those authoritative ids off the context with no
change (plan D2).

---

## 2. Correlation-source resolution (ADR-0012 §1)

**Shipped in core** (`rust-boot-core/src/context/propagation.rs`), not
`config/correlation.rs`, and identical inbound/outbound (the single
`DefaultPropagator`). `resolve_correlation` now takes an
`active_trace_id` parameter rather than re-reading `traceparent`:

```rust
pub enum CorrelationSource { CorrelationId, RequestId, TraceId }   // kebab serde, default CorrelationId

impl DefaultPropagator {
    pub fn resolve_correlation(&self, carrier: &dyn ContextCarrier,
                               active_trace_id: Option<&str>) -> String {
        // source header → sanitize(max_length) → UUIDv4 fallback;
        // TraceId source uses active_trace_id (already parsed from traceparent by `extract`)
    }
}
```

| `source` | reads | fallback |
|---|---|---|
| `correlation-id` (default) | `x-correlation-id` | UUIDv4 |
| `request-id` | `x-request-id` | UUIDv4 |
| `trace-id` | the active trace id (W3C `traceparent`) | UUIDv4 (defensive) |

**Where it is attached:** (a) `RequestContext` correlation at extract time,
(b) the request span's `correlation_id` field and every log line inside it
(§1), (c) the response via `echo` (ADR-0012; web `ContextLayer`), (d) the
outbound header via `DefaultPropagator::inject` (http-client, lld/07).

**Config binding (Increment 11):** the policy arrives at runtime via
`ContextConfig` (`#[config(prefix = "context")]`, core) — ADR-0012 §1's
`context.correlation.*` path maps to `context.propagation.correlation.*`
(one policy tree; recorded on ADR-0012 as well).

---

## 3. Redaction rules (ADR-0013 + ADR-0006 §4)

| Rule | Enforcement point | Status |
|---|---|---|
| Never log `Authorization` | `SecretString` `Debug` = `SecretBox<str>([REDACTED])`; fmt layer never receives the value | ✓ (test-pinned) |
| No credentials in tracing baggage | the request span records correlation/method/path/service/ids only — never `SecurityContext` | ✓ |
| Redact sensitive headers in errors | web error-mapping strips `Authorization`/`Cookie` before `ProblemDetail` | ✓ (Increment 5) |
| Never propagate cookies | HTTP client — reqwest `cookies` feature not compiled (structural) | ✓ (Increment 7) |
| Secrets never in config dumps | actuator `/env` redaction | **increment 10** (endpoint not built) |
| `SecretString` never serialized | **compile-blocked**: `str: !SerializableSecret`, so `SecretString: !Serialize`; where a serialized view is unavoidable, `serialize_secret_redacted` emits `"[REDACTED]"` | ✓ (helper + compile_fail doctest) |

```rust
// rust-boot-observability/src/redact.rs  (shipped) — the sanctioned view
pub fn serialize_secret_redacted<S: Serializer>(secret: &SecretString, s: S) -> Result<S::Ok, S::Error> {
    let _ = secret;                 // value never read
    s.serialize_str("[REDACTED]")
}
pub fn serialize_opt_secret_redacted<S>(secret: &Option<SecretString>, s: S) -> …; // Some ⇒ REDACTED, None ⇒ null
```

### CI lint follow-up (ADR-0013 §Risks) — status

Partly enforced **statically by the type system** rather than a lint rule:
secrecy's `SerializableSecret` marker blocks plaintext serde serialization at
compile time (a struct with a `SecretString` field cannot `#[derive(Serialize)]`
without the field attribute), and `Debug`/`Default`-only derives on
`SecurityContext` (no `Clone`/`PartialEq`) are pinned by an executable
derive-audit test. A dedicated `cargo-dylint`/`semgrep` scan for
`.expose_secret()` near `tracing!`/`format!` macros remains a good
defense-in-depth addition but is **deferred** — the highest-value rule
(serialize-leak) is already a compile error.

---

## 4. Messaging crate — carrier binding (shipped increment 12; broker adapters proposed in ADR-0031)

`rust-boot-messaging` now ships the **binding**: `MessageHeaders`
(`ContextCarrier`), `MessageEnvelope`, `MessageHandler`, `publish_headers` /
`consume_context`, and `LoopbackBus` as the dummy in-process transport
(HLD-04 §7). The "correlation/trace/tenant on, Authorization never" rule is
enforced structurally rather than by policy — no credential argument on the
publish side, and a no-credential carrier view on the consume side, because
core's `extract` honours an inbound `authorization` header (correct for HTTP,
forgeable for a message).

The outbound strip is not redundant with core's design: `policy.headers` whitelists
*attributes*, and core's `extract` copies an inbound header of a whitelisted name
into attributes — so `context.propagation.headers = ["authorization"]` alone would
put the caller's bearer on every consumer's topic. `publish_headers` drops the
credential name regardless of config, and `consume_context` hides it on the way in.

The broker adapter design is now specified in **ADR-0031**, HLD-06
(`docs/hld/06-messaging.md`) and LLD-12 (`docs/lld/12-rust-boot-messaging.md`):
wrapper-only `MessageTransport` adapters over `rdkafka`, `lapin`, `fe2o3-amqp`,
`pulsar` and `mqi`, with capabilities, automatic/manual acknowledgement, shared
retry/DLQ policy, explicit `transport_from_config(&Config)` provider selection and
per-publish/delivery `tracing` spans. It is proposed and not yet implemented.
`LoopbackBus` is intentionally not auto-configured (an app that gets an in-memory
bus by default has a bug — ADR-0001), and no messaging auto-configuration module is
added in v1 (broker connection is async while `AutoConfigureFn` is synchronous), so
the autoconfigure module list in LLD-02 §2 still has exactly one entry
(`http-client`).

---

## 5. Decisions log (previously open/proposed, now resolved)

- **`ObservabilityConfig` shape** — resolved: `{ service_name, log_filter,
  json_logs, otlp_endpoint }`, bound via `#[config(prefix = "observability")]`.
  A sampling knob is deliberately absent (see below). ADR-0021 adds
  `log_format`/`log_pattern` for config-driven line formatting (§6, shipped).
- **OTLP transport** — resolved: HTTP via reqwest (no gRPC/tonic in the tree),
  endpoint-gated; local provider always installed so W3C ids exist regardless.
- **Metrics hook** — resolved: Prometheus recorder installed once in `init`;
  request counters/duration recorded through the `metrics` facade in the web
  `ContextLayer` (`http_requests_total{method,status}`,
  `http_request_duration_seconds{method}`). Raw request **paths are not
  labels** (unbounded cardinality); templated route labels await actuator route
  introspection (increment 10).
- **`trace-id` correlation fallback** — retained as proposed: UUIDv4 defensive
  fallback (core already implements it; `resolve_correlation`).
- **Sampling default** — resolved for now: **parent-based, always-on** (OTel
  SDK default sampler; `TracerProvider::builder().build()`). A rate/head
  sampler is left as a config knob for a cardinality pass — the guarantee
  increment 8 depends on (trace id always present) holds under always-on.
- **CI lint mechanism** — resolved: largely superseded by compile-time serde
  blocking + derive-audit test (§3); a dedicated lint is optional follow-up.

---

## 6. Log line format (ADR-0021) — shipped 2026-12-18

> **Status (2026-12-18):** built. `PatternFormat` lives in
> `rust-boot-observability/src/format.rs`; `ObservabilityConfig` carries
> `log_format`/`log_pattern`; the example binaries bind `observability.*`
> before installing the subscriber.

The fmt layer's line shape becomes configuration instead of a fixed built-in
format. `ObservabilityConfig` grows:

```rust
pub enum LogFormat { Full, Compact, Pretty, Json, Pattern } // default Full
pub log_format: Option<LogFormat>, // None = legacy: json_logs, else Full
pub log_pattern: String, // default "%d{ISO8601} %-5p %t - %m%n"
```

`json_logs` stays as a back-compat alias (`log_format` wins; `Option` records
presence, `resolved_log_format()` applies the precedence). The pattern is a
log4j subset parsed **once** at `init`; an unknown token fails startup
(`ObservabilityError::BadPattern`):

| Token | Meaning |
|---|---|
| `%d` / `%d{ISO8601}` | timestamp (subscriber timer) |
| `%p` / `%level`, `%-5p` | level, with padding |
| `%t` | target |
| `%m` / `%msg` | formatted message fields |
| `%n` | newline |
| `%s` / `%span` | current span name |
| `%X{field}` | span field by name (`trace_id`, `correlation_id`, …) — the MDC analogue |
| `%f`, `%L`, `%T` | file, line, thread name |
| `%%` | a literal `%` |

Implementation: `PatternFormat` implements
`tracing_subscriber::fmt::FormatEvent`, selected in `init_with` when
`log_format = pattern` (other variants map to the existing
`full`/`compact`/`pretty`/`json` builders). The layer is paired with
`JsonFields`, so `%X{field}` sees fields recorded after span creation
(`span.record("trace_id", …)`) as well as at creation; a plain `key=value`
field string is also understood.

```yaml
observability:
  service_name: sample-rust-boot
  log_format: pattern
  log_pattern: "%d{ISO8601} %-5p [%t] %X{trace_id} - %m%n"
```

**Wiring:** `web-demo`/`sample-rust-boot` `main.rs` now build their merged
`Config`, `extract_prefix("observability")`, and pass it to `init` before
`run_with` (previously the struct was hardcoded and `application.yml` ignored).
The sample's sqlx/ORM noise filter moved into `application.yml`.

Why not `log4rs`/`tracing-log`: two logging worlds in one process and the span
fields (`trace_id`, `correlation_id`) disappear on the `log` side
(ADR-0021 §Alternatives).

Tests shipped with it: parser units (padding, timer, unknown token), a
scoped-subscriber render assertion, strict-config binding, and the
bad-pattern-before-install check in `pipeline_smoke`.
