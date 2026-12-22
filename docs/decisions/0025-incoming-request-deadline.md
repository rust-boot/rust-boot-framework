# 0025. Incoming request deadline (`server.request-timeout-ms`)

- **Status:** accepted
- **Date:** 2026-12-23
- **Builds on:** ADR-0005 (axum + tower + tokio is the web substrate), ADR-0006 (request context / `ContextLayer`), ADR-0014 (fail-fast startup validation).
- **Uses:** `tokio::time::timeout`, `rust-boot-core` configuration (`Config::extract_prefix`).
- **Relates to:** ADR-0026 (outbound transport timeouts) — together they define the deadline budget.

## Context

The web tier had no inbound deadline. `build_root_router` installs `ContextLayer` and `ProblemLayer` only; nothing bounds how long a handler may run. A request that fans out to slow downstreams (a 5 s call plus a 40 s call is a normal shape) can therefore hold a connection for minutes, and a caller that gave up long ago leaves work running.

Three forces shape the decision:

1. **Cancellation is desirable.** When an inbound deadline expires, the handler future is dropped. Because reqwest requests are futures too, their in-flight downstream calls are dropped with it — the work stops instead of being orphaned.
2. **The error contract already exists.** `ProblemLayer` guarantees every error response is `application/problem+json` (LLD-03 §5.5). A timeout response that bypasses it would be the one non-conforming error shape.
3. **`axum::serve` exposes no hyper connection limits.** Header-read / idle / slowloris timeouts are not reachable through the substrate as used; an inbound *request* deadline is the part the framework can own.

## Decision

### 1. Configuration: `server.request-timeout-ms`

```yaml
server:
  request-timeout-ms: 50000   # absent or 0 = no deadline
```

- Bound from the merged `Config` by a plain serde `ServerConfig` (`#[serde(default)]`, kebab-case alias, snake_case field name so env overrides work), **not** a `#[config]` component. Same rationale as ADR-0023: a downstream binary can drop a `linkme` descriptor CGU, and a deadline silently disappearing is the wrong failure mode.
- Absent or `0` means **no deadline** (opt-in). A framework default was rejected: long-poll, SSE/streaming and batch handlers legitimately outlive any arbitrary default.
- An unparseable value is a startup `WebError::InvalidConfig { section: "server", .. }`, never a request-time panic.
- The section is intentionally **not** `deny_unknown_fields`: `server.*` is a shared namespace (the sample's `app.server.port` lives under a different prefix, and future server-wide keys may appear).

### 2. Enforcement: `RequestTimeoutLayer` inside `ContextLayer`

`rust-boot-web/src/timeout.rs` mirrors the shape of `ProblemLayer`/`ContextLayer`:

```rust
let response = match tokio::time::timeout(self.timeout, inner.call(req)).await {
    Ok(resp) => resp,
    Err(_) => {
        tracing::warn!(timeout_ms, "incoming request timed out");
        AppError::Timeout.into_response()
    }
};
```

Layer order (outermost → innermost) in `build_root_router_selecting`:

```
ContextLayer
  → RequestTimeoutLayer      (only when configured)
    → ProblemLayer
      → Router
```

- Inside `ContextLayer` so the timeout response still carries the correlation echo.
- Outside the router so body extraction, extractors and the handler are all covered.
- Applied in `build_root_router`, so every app (and the test server) gets it with zero wiring; `harden_router` (ADR-0023) stays last/outermost and still decorates the timeout response with headers/CORS.

### 3. Response: `AppError::Timeout` → 504 `problem+json`

```rust
#[error("request timed out")]
Timeout,
```

- `status()` → `504 Gateway Timeout`.
- `ProblemDetail`: kind `https://rust-boot.dev/errors/timeout`, title `Gateway Timeout`, fixed detail; no internal state leaked.
- The choice is 504, not 408 or 503. 408 says the *client* was too slow sending the request (wrong: the server was working), 503 says the service is unavailable (wrong: it is overloaded/slow for this one request), and 504 is what callers and gateways already interpret as "the server did not answer in time". Alternatives considered: 408 (tower-http's default), 503 (Spring's async default).

### 4. Scope limits (documented, not TODOs)

- Bounds the **response future**, not a streamed body: a handler that returns a long-lived stream is not cut off.
- Does not replace hyper's connection-level read/idle timeouts (not exposed by `axum::serve`); apps needing slowloris protection must build their own hyper server.
- The layer is opt-in and has no effect when `server.request-timeout-ms` is absent.

## Deadline budgeting (normative guidance)

An inbound deadline must be larger than the worst-case downstream budget plus handler overhead:

- sequential downstream calls: `request-timeout > Σ client timeouts`
- concurrent calls: `request-timeout > max client timeout`

A 50 s request deadline with a 5 s and a 40 s sequential call leaves 5 s of headroom, which is thin but sound; 55 s is safer. The inverse rule matters too: a named client's timeout should never exceed the inbound deadline it serves.

## Alternatives considered

- **`tower-http::timeout::TimeoutLayer`.** Rejected as the sole mechanism: it answers with an empty **408** that bypasses the problem+json contract. A custom layer is ~60 lines and keeps one error shape.
- **`tower::timeout::TimeoutLayer` + error mapping.** Viable, but requires mapping `Elapsed` through the service error type; the direct `tokio::time::timeout` in a web-owned layer is simpler and testable without new tower features.
- **Apply in `harden_router`.** Rejected: hardening is an explicit last call for response decoration; a request deadline is core request policy and should not depend on the app remembering a call.
- **A non-zero framework default.** Rejected (see §1): it would silently break streaming and long-poll endpoints.
- **408 for parity with tower-http.** Rejected: semantically it blames the client.

## Consequences

**Easier:**
- Deadline budgets are expressible end to end: `server.request-timeout-ms` vs `http-client.*` timeouts.
- Timed-out requests cancel their downstream work by construction.
- One error shape for every failure, including this one.

**Harder / trade-offs:**
- A too-small deadline turns slow-but-correct handlers into 504s; the config is global, not per-route (per-route overrides are a future extension).
- Streaming responses are only bounded until the response starts.
- Tests must use short real durations (or tokio's test time), since the layer uses the runtime clock.

**Normative rules (do not regress):**
1. Absent/`0` ⇒ no layer; behavior is unchanged.
2. The timeout response is `application/problem+json` 504.
3. The layer sits inside `ContextLayer` and outside the router.
4. Expiry drops the handler future (downstream cancellation), never detaches it.
5. Invalid config fails startup with a named error.

## Related

- ADR-0005: web substrate; ADR-0006: `ContextLayer`; ADR-0014: startup validation.
- ADR-0023: `harden_router` stays outermost.
- ADR-0026: outbound transport timeouts and named clients.
- LLD-03 §3/§5/§10, HLD-03 §2.3, HLD-04 §6.

## Implementation note (2026-12-23)

Shipped in `rust-boot-web`:

- `src/timeout.rs` — `ServerConfig` (`server.request-timeout-ms`, absent/`0` =
  none), `RequestTimeoutLayer` / `RequestTimeoutService` (`tokio::time::timeout`,
  clone-on-call like `ProblemLayer`).
- `src/error.rs` — `AppError::Timeout` → 504, kind
  `https://rust-boot.dev/errors/timeout`.
- `src/router.rs` — the layer is installed inside `ContextLayer` and outside
  `ProblemLayer`/router, only when configured; malformed config aborts
  `build_root_router`.
- Tests: 504 + `problem+json`, fast pass-through, absent/`0`/malformed config
  binding, router-level rejection of a malformed section.

