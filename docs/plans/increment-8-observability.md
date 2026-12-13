# Increment 8 Plan — Observability (LLD-08, ADR-0006 §5, ADR-0012/0013)

**Sources:** `docs/lld/08-rust-boot-observability.md`, ADR-0006 §5, ADR-0012 §1,
ADR-0013, progress-plan §8 checklist.
**Scope decisions (agreed):**
- **OTLP HTTP export, config-gated** (reqwest — already in the tree — not tonic).
- **Pins bumped to current majors** (opentelemetry/sdk/otlp 0.33,
  tracing-opentelemetry 0.34, metrics 0.24, metrics-exporter-prometheus 0.18),
  compile-verified; fallback to the coherent 0.30 line only if API friction is
  disproportionate.
- **Metrics: facade + Prometheus recorder + http counters**; exposition
  endpoint stays actuator (increment 10).

## Key design resolutions

- **D1 — where OTel-specific code lives.** `tracing-opentelemetry` makes *any*
  `tracing` span an OTel span once the layer is installed (observability's
  `init`); the only OTel-aware primitives are (a) W3C parent extraction from
  inbound headers and (b) reading trace/span ids off the active span. Both
  live in **rust-boot-observability** (`request_span`, `current_trace_ids`).
  `rust-boot-web` gains an optional `otel` feature whose only job is:
  ContextLayer wraps the request in `observability::request_span(…)` +
  `.instrument(span)` and patches the extracted `RequestContext` with the
  span's ids. Core gains one tiny API: `RequestContext::with_trace_ids`.
  Dependency graph stays acyclic: observability → core (+OTel deps);
  web/otel → observability; examples opt in via the umbrella `web` feature.
- **D2 — "never a parallel store" (ADR-0006 §5) lands by construction.**
  `ctx.trace_id()/span_id()` become the active OTel trace's ids; the
  http-client keeps reading `ctx` (LLD-07) and is therefore authoritative
  with **zero changes** — the v0.1 `01`-flags caveat in core's fallback
  injection gets superseded for span-carrying requests. LLD-07 §5's
  "inject from active span via global propagator" is thereby satisfied at the
  data-flow level, not the code-path level. Recorded in docs.
- **D3 — propagation reuses `ContextCarrier`.** W3C extraction feeds the
  opentelemetry `Extractor` from a core `ContextCarrier` borrow (keys+get),
  ADR-0016 style: no second header abstraction, no `http` dep in observability.
- **D4 — counters are unconditional in web, recorder is opt-in.** The
  `metrics` facade is a cheap no-op when no recorder is installed; web depends
  on the facade only. `init()` installs the Prometheus recorder (handle
  retrievable via `observability::prometheus_scrape()` for actuator/increment
  10 and tests).
  Names: `http_requests_total{method,path,status_class}` counter +
  `http_request_duration_seconds` histogram (bounded, documented — LLD §5's
  "code-phase detail" resolved here).
- **D5 — sampling (LLD §5 open):** default **parent-based, always-on**
  (root: on; child: follow parent's sampled flag). Rate limiting deferred with
  a config stub — cardinality control is meaningless without an exporter
  story in place; documented decision.
- **D6 — redaction:** secrecy's `Debug` is already `[REDACTED]` (verified by
  test). The trap is secrecy's **serde** impl (serializes plaintext when the
  feature is on — our workspace pins `secrecy` with `serde`!): ship
  `secret_redacted_serialize` (`#[serde(serialize_with = …)]` target) and a
  test *pinning* the trap exists so docs can't drift. CI-lint mechanism
  stays deferred (proposed dylint/semgrep — separate follow-up).
- **D7 — no-endpoint init still installs the OTel provider** (spans get real
  trace ids locally; export is what's gated) — demo value: correlation ids
  and trace ids agree without a collector.

## Steps

**Step 1 — pins + pipeline init** (`rust-boot-observability`)
- Workspace: bump otel pins to 0.33/0.34/0.18 line, add `opentelemetry_sdk`,
  `metrics`, `metrics-exporter-prometheus`; `opentelemetry-otlp` →
  default-features=false + `trace` + HTTP (reqwest blocking) — **compile gate
  first** (the 0.27/0.33 SDK builder API churn is the known risk; fallback
  recorded).
- `ObservabilityConfig` (`#[config(prefix = "observability")]`):
  service_name, log_filter (env-filter), json_logs, otlp_endpoint,
  (sampling stub). `init(&ObservabilityConfig)`: registry subscriber →
  fmt layer (env-filter, json|compact) → otel layer (provider w/ OTLP batch
  exporter if endpoint, else local-only) → metrics recorder install (prometheus).
  Global `OnceLock` for the scrape handle; `set_default` (not try_init) so
  test-binary semantics are deterministic… (verify: one subscriber per binary).
- Tests: config defaults; init smoke in its own test binary (globals).
- Commit: `feat(observability): Increment 8 step 1 — pinned OTel stack + subscriber/metrics pipeline init`

**Step 2 — span contract + trace-id bridge** (observability + core one-liner)
- `request_span(carrier, ctx-less inputs: method, path, service, correlation)
  -> tracing::Span`: `info_span!("http_request", correlation_id, trace_id,
  span_id, http.method, path, service)` — parent set from carrier's
  `traceparent` via `TraceContextPropagator` (D3); ids read back via
  `current_trace_ids() -> (Option<String>, Option<String>)`.
- core: `RequestContext::with_trace_ids(self, trace, span) -> Self`.
- Tests: in-memory exporter seam — parent-continuation (incoming traceparent
  ⇒ exported span same trace id, new span id), field contract present,
  no-incoming-trace ⇒ fresh trace id.
- Commit: `feat(observability,core): Increment 8 step 2 — span-field contract, W3C parent extraction, trace-id bridge`

**Step 3 — web `otel` feature + metrics recording**
- `ContextLayer` (feature on): build ctx (as today) →
  `let span = observability::request_span(...)`; ctx = ctx.with_trace_ids;
  instrument with_context(...).await; record counters/duration on completion
  (unconditional facade calls).
- web Cargo: optional `rust-boot-observability` + feature `otel`; `metrics`
  facade dep; umbrella `web` feature enables `rust-boot-web/otel`.
- Tests: feature-off regression (existing web suite green); feature-on
  integration in observability (dev-dep web/otel, in-memory exporter):
  exported span carries the request's correlation id; ctx ids match.
- Commit: `feat(web,observability): Increment 8 step 3 — request span + instrument in ContextLayer, http metrics counters`

**Step 4 — redaction rails** (ADR-0013)
- `serde_redacted` helper + secrecy-trap test (plaintext serializes today —
  pinned as a test + doc warning), SecurityContext derive audit (not
  Serialize/PartialEq), ProblemDetail redaction already shipped (5) — doc note.
- Commit: `feat(observability): Increment 8 step 4 — redaction helpers + secrecy serde-trap pin`

**Step 5 — web-demo + live verify**
- main(): `rust_boot_observability::init(...)` early; json_logs off by
  default via env; run live: request logs show contract fields, correlation
  == trace continuity through `/propagate`, `prometheus_scrape()` shows the
  counters. (No new endpoint — that's increment 10.)
- Commit: `feat(examples): Increment 8 step 5 — web-demo observability pipeline live-verified`

**Step 6 — docs sync**
- LLD-08 reconciliation (init-as-shipped, D1–D7; §1 code updated; §5 open →
  resolved log); LLD-07 §5 note (D2); LLD-03 §4 deferred-note → shipped;
  README status/Implemented row + risks (sampling, redaction trap);
  progress-plan header/checklist/§8; plan implementation notes.
- Commit: `docs: Increment 8 complete — LLD-08/07/03 reconciliation + README/plan sync`

## Definition of done

- workspace `cargo test` green (119 + new), clippy clean libs, fmt clean.
- An axum request through web-demo produces: fmt-layer log lines with the
  span-field contract; an OTel span whose trace id equals
  `RequestContext.trace_id`; outbound `/propagate` carries a `traceparent`
  whose trace id **equals the inbound request's span's trace id** (live check).
- `http_requests_total` visible in `prometheus_scrape()` after traffic.
- OTLP path compile-verified (exporter builds; endpoint-gated — no collector
  needed for tests; in-memory exporter seam tested).
- Sampling decision + no-endpoint behavior documented.

## Risks

| Risk | Mitigation |
|---|---|
| 0.33/0.34 SDK/propagator API churn breaks the LLD's sketched init | Step 1 is a compile gate first thing; documented fallback = coherent 0.30 line |
| Global subscriber/recorder install collides across tests | Pipeline tests live in dedicated test binaries (increment-5 lesson); `set_default` + OnceLock guard |
| metrics-exporter-prometheus recorder install is once-per-process | same binary discipline; assertions read the shared handle |
| tracing-opentelemetry parent-set ordering (span created before ids exist) | ids read AFTER construction, patched into ctx before task-local entry (step-2 test pins it) |

---

## Implementation notes (recorded during 8)

- **Span-field completeness caught LIVE:** the first web-demo run rendered
  `http_request{correlation_id, http.method, path, service}` but empty
  `trace_id/span_id` — request_span declared them `Empty`, and ContextLayer
  patched only the CONTEXT, never `span.record`ed them. Step 5 records both
  inside the instrumented scope; the contract table now matches reality.
- **Clobber-on-None caught by test:** the first ContextLayer bridge called
  `with_trace_ids(None, None)` unconditionally, erasing header-extracted ids
  when no pipeline was installed — the web feature-on fallback test failed
  loudly; patch is now applied only on `(Some, Some)`.
- **D4 refinement shipped:** `http_requests_total{method,status}` — request
  paths excluded from labels (unbounded cardinality); templated labels are
  an actuator/increment-10 item.
- **ADR-0013 turned out stronger than planned:** secrecy gates `Serialize`
  on `SerializableSecret`, which `str` does not implement — the serde
  plaintext leak is a COMPILE error, not just a convention (pinned as a
  compile_fail doctest); the redaction helper remains for the sanctioned
  serialized-view case.
- **Umbrella wiring:** `web = [... "rust-boot-web/otel" ...]` — starter-style
  fluency; the web crate alone keeps otel OFF by default.
- **Test topology:** tracing-opentelemetry 0.34 `set_parent` returns a
  Result (best-effort, commented); in-memory exporter = SDK `testing`
  feature in dev-deps; bridge tests use scoped
  `tracing::subscriber::with_default` + current-thread runtime (thread-
  local dispatcher survives block_on); web/otel e2e lives in
  observability/tests via an allowed dev-dep cycle, not web's own suite.
