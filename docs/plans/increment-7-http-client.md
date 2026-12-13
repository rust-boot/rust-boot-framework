# Increment 7 Plan — HTTP client (LLD-07, ADR-0006/0012/0016)

**Sources:** `docs/lld/07-rust-boot-http-client.md`, ADR-0006 §4–6, ADR-0012,
ADR-0016, ADR-0013, HLD-04 §5–6.
**Ground truth already shipped (increments 1–5):** core's full
`PropagationPolicy`/`DefaultPropagator` machinery (tested), web's inbound
`HeaderMapCarrier`, `current_context()`/`with_context` task-locals,
`ContextBuilder::register` (6a) for runtime-built clients.

## Scope decisions (settling LLD §5's open items)

- **S1 — ADR-0016 orphan-rule amendment:** the binding is a
  `HeaderMapCarrier<'a>(&mut HeaderMap)` **newtype in this crate** (outbound:
  `set` writes; `get` reads), mirroring web's inbound read-only newtype — an
  `impl ContextCarrier for http::HeaderMap` inside http-client would be a
  foreign-trait-on-foreign-type orphan violation. ADR-0016 gets an
  implementation-note; no decision reversal (core stays HTTP-free).
- **S2 — trace injection source:** `RequestContext.trace_id()/span_id()` with
  the existing v0.1 `traceparent` format from `DefaultPropagator` — **not**
  OTel spans (that's increment 8; this crate drops its `rust-boot-observability`
  scaffold dep). W3C flags `01` fallback documented as the same one core uses.
- **S3 — allowed-host matching: exact only** (core `AuthorizationPolicy::allows_host`
  semantics, unchanged). Suffix/subdomain matching deferred — security-sensitive.
- **S4 — both context paths:** `send()` reads `current_context()` (the
  Spring-DX path, LLD §1); `send_with(&ctx, …)` is the explicit-primary path
  per ADR-0006 §3 and the deterministic test seam. `send()` = `send_with(current_context)`.
- **S5 — retries: opt-in, honest.** `max_retries` default **0**; retryable =
  connect/transport errors only on **bodyless idempotent** methods (via
  `RequestBuilder::try_clone`, which returns `None` for streamed bodies —
  no retry then); exponential backoff (×2, capped 2s, no jitter in v1 —
  documented). HTTP-status retries: **not in v1** (needs response-peek
  semantics; documented as open).
- **S6 — errors:** `send` returns `Response` for 4xx/5xx (reqwest semantics —
  `response.error_for_status()` is the app's call); `ClientError` wraps the
  transport layer (Timeout/Connect/Other(anyhow)/InvalidRequest). No
  dependency on `rust-boot-web` (ADR-0006 §6: client stands alone); apps map
  to `AppError::Upstream` themselves — shown in web-demo.
- **S7 — `TokenExchanger`** ships here (LLD §5 provisional "not core": agreed —
  outbound-specific). Precedence per LLD §4 table: exchange → exchanged bearer;
  no exchanger + host allowed → raw bearer forward; else nothing. Cookies:
  never touched (reqwest cookie store kept **disabled** on the built client —
  hard rule, asserted in a test).
- **Example:** web-demo gains an in-process "backend" stub server + a
  `/propagate` route calling it through `BootHttpClient`, proving correlation
  continuity and auth gating live.

## Steps (each: code + tests + commit)

**Step 1 — client core** (`BootHttpClient`, builder, outbound carrier, send/send_with)
- `carrier.rs`: `HeaderMapCarrier<'a>(&'a mut HeaderMap)` with real `set`
  (case-insensitive `get` like web's, invalid names/values silently absent —
  symmetric semantics; shared-test note from ADR-0016 followed by
  mirroring web's tests).
- `client.rs`: `BootHttpClientBuilder` { propagator (DefaultPropagator or
  policy), timeout, connect_timeout, user_agent, base_url?, max_retries } →
  `BootHttpClient` (Clone, reqwest::Client + Arc builder-state).
- `send_with`: inject via `DefaultPropagator::inject` on the carrier, then
  host gate from the request URL (`reqwest::Request::url().host_str()`) →
  `inject_authorization`. `send()` wraps ambient.
- `error.rs`: `ClientError` mapping from `reqwest::Error` (timeout vs connect).
- Remove `rust-boot-observability` dep. Unit tests via reqwest's own
  `RequestBuilder` inspection (`build()` → read headers) + one real
  bind-ephemeral-axum-stub test per send path.
- Commit: `feat(http-client): Increment 7 step 1 — BootHttpClient + outbound carrier + policy propagation`

**Step 2 — credentials: host-gated raw bearer + `TokenExchanger`**
- `token.rs`: `TokenExchanger` trait (async_trait, `exchange(incoming, audience)`),
  precedence exactly LLD §4 table; `TokenError`.
- Tests: stub server asserts — no auth header by default; raw bearer only to
  listed host; exchanged token used when exchanger configured; unlisted host
  gets nothing even with exchanger; cookie headers never copied.
- Commit: `feat(http-client): Increment 7 step 2 — TokenExchanger + secure-by-default credential paths`

**Step 3 — timeouts + opt-in retries**
- Builder wiring to reqwest config; retry loop per S5 with backoff; `try_clone`
  un-retryable path (buffered body).
- Tests: stub that delays (timeout mapping) + stub that fails first connect…
  transport-flaky server is awkward without drop; pragmatic: retry loop tested
  by counting `try_clone` eligibility + a stub that closes the connection on
  attempt 1 via a listener that rejects once — fallback to unit-testing the
  retry predicate + e2e single test if flaky.
- Commit: `feat(http-client): Increment 7 step 3 — timeouts, opt-in idempotent retries`

**Step 4 — web-demo downstream**
- In-process axum "backend" on an ephemeral port (started in main before
  run_with) that echoes `x-correlation-id`/`traceparent`/`authorization`
  values as JSON; `GET /propagate` handler calls it through a registered
  `BootHttpClient` (concrete leaf via `register`) — inbound correlation id
  flows through the task-local into the outbound request automatically;
  `/propagate?auth=1` shows the raw-forward allow-list behavior.
- Live verify: `curl /propagate` echoes the same correlation id as the
  response header of the inbound request; unlisted backend host ⇒ no bearer.
- Commit: `feat(examples): Increment 7 step 4 — web-demo downstream call with context propagation`

**Step 5 — docs sync**
- LLD-07 reconciliation: shipped type names (`CorrelationPolicy` etc.), S1–S7
  resolutions recorded, §5 open-items closed (trace-source = increment 8,
  host-matching exact, carrier newtype per ADR-0016 amendment, send_with shipped).
- ADR-0016: implementation note (newtype vs impossible direct impl).
- README: status 1–7, Data/Web table row + new "HTTP client" row, quick start,
  risks (retry honesty, cookies off).
- progress-plan: header, ground rules (if any change), Increment 7 ✅ with
  detail, §8 next actions → increment 8 (observability).
- Commit: `docs: Increment 7 complete — LLD-07 reconciliation + ADR-0016 note + plan/README sync`

## Definition of done

- `cargo test --workspace` green (94 + new), clippy clean on lib crates, fmt clean.
- Outbound propagation matches inbound defaults: same `DefaultPropagator`
  policy types, same header names, same correlation semantics (ADR-0012
  "resolved consistently" follow-up satisfied).
- Secure-by-default proven by tests: auth off+unlisted ⇒ nothing sent;
  whitelist empty ⇒ attributes don't leak; cookies never.
- web-demo live-proves correlation continuity across a real client hop.
- Increment 8 hook preserved: OTel-based trace injection swaps S2's fallback
  later without API change (`propagator` is already the injection seam).

## Risks

| Risk | Mitigation |
|---|---|
| Retry semantics under-load untestable without chaos harness | Opt-in, transport-only, idempotent-only, default-off — predicate unit-tested, one e2e where feasible |
| HeaderMapCarrier drift vs web's inbound newtype | Mirror the same get-semantics + duplicate web's carrier tests here |
| `traceparent` flags `01` fallback looks authoritative | Documented (S2); increment 8 replaces source, not API |
| reqwest `try_clone` on buffered bodies silently non-retryable | Explicit test + doc: buffered non-GET retries return the original error |

---

## 6. Implementation notes (recorded during 7)

- **Added step 4 (`Outbound`)** — not in the original plan: the pass-through
  verbs from step 1 made `client.get(url).send()` (HLD-04 §6's literal
  promise) *skip* propagation via reqwest's own `send`. Verbs now return a
  client-bound `Outbound` whose `send()` is the pipeline; both fluent and
  bypass paths are pinned by tests.
- **reqwest `query()` defers serialization errors** to build time — the
  forwarding method returns `Self` (not `Result`); errors surface as
  `ClientError::Invalid` at send.
- **Cookies off structurally:** reqwest's `cookies` feature is absent from
  this crate's graph, making ADR-0012's hard rule compile-enforced.
- **`serde` added as a dep** for the `json/form/query` forward signatures;
  **`tokio` (time)** for backoff sleep.
- **Observability scaffold dep dropped** (S2): trace source ships from
  `RequestContext`, not OTel spans (increment 8 swaps the source behind the
  same `DefaultPropagator` seam).
- Final tallies: 25 crate tests (7 unit, 10 propagation, 5 credentials,
  3 retry) + web-demo live `/propagate` verification; workspace 119 green.
