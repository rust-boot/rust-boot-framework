# LLD — rust-boot-http-client

**Purpose:** Specify the outbound HTTP client (`BootHttpClient`) and its context-propagation path: read the `RequestContext` (explicit or ambient), apply the propagation policy (ADR-0012), inject correlation id + trace headers + gated bearer, and execute. Also resolves the `ContextCarrier`-for-`HeaderMap` question.

**Feeds from:** HLD-01 §3, HLD-04 §5–6, ADR-0006 §4–6, ADR-0012, ADR-0013, ADR-0016.

**Feeds into:** `lld/01` (reads `RequestContext`/`current_context`), `lld/03` (inbound mirror), `lld/08` (trace injection source), `lld/06` (mapping table).

> **Reconciled 2026-11-25 against the shipped Increment 7**
> (`docs/plans/increment-7-http-client.md`): §1 records the fluent
> `Outbound` send path and the status-is-not-error contract; §2 points at
> the types as they actually shipped in core (`CorrelationPolicy`, flat
> bools); §3 resolves per ADR-0016 *as amended* (newtype — the direct impl
> is an orphan violation); §4 records fail-closed exchange; §5 is now a
> resolved-decisions log.

---

## 1. `BootHttpClient` (reqwest wrapper)

```rust
// rust-boot-http-client/src/client.rs  (shipped)

#[derive(Clone)]
pub struct BootHttpClient {
    inner: reqwest::Client,
    propagator: DefaultPropagator,               // core's policy engine (ADR-0012)
    token_exchange: Option<Arc<dyn TokenExchanger>>,
    retry: Retry,                                // max + base backoff; OFF by default
}

impl BootHttpClient {
    pub fn builder() -> BootHttpClientBuilder;

    // Verbs return a CLIENT-BOUND request, not a raw reqwest builder:
    pub fn get<U: IntoUrl>(&self, url: U) -> Outbound<'_>;
    // post / put / patch / delete / head likewise

    // Builder-style entry points (accept Outbound or raw RequestBuilder):
    pub async fn send(&self, req: impl Into<RequestBuilder>) -> Result<Response, ClientError>;
    pub async fn send_with(&self, ctx: &RequestContext, req: impl Into<RequestBuilder>)
        -> Result<Response, ClientError>;
    pub async fn send_bare(&self, req: impl Into<RequestBuilder>) -> Result<Response, ClientError>;
}

pub struct Outbound<'a> { client: &'a BootHttpClient, builder: RequestBuilder }
impl<'a> Outbound<'a> {
    pub async fn send(self) -> Result<Response, ClientError>;          // ambient path
    pub async fn send_with(self, ctx: &RequestContext) -> Result<Response, ClientError>;
    // chain forwards: json, form, query, header, headers, body, basic_auth
    pub fn into_builder(self) -> RequestBuilder;  // escape hatch — see below
}
```

**Why verbs return `Outbound` (not `reqwest::RequestBuilder`):** HLD-04 §6
promises `http_client.get(url).send().await?`; a raw builder's `.send()` is
*reqwest's* and would silently skip propagation. `Outbound::send` is the
pipeline. `into_builder()` remains the documented escape hatch (pinned by
test: its reqwest-side `.send()` sends nothing propagated; pass it to
`client.send()` instead).

### The send pipeline (shipped)

```
send / send_with:
  1. req.build() → Request                                   (failures: ClientError::Invalid)
  2. ctx = explicit (send_with) or current_context() (send); none ⇒ execute unmodified
  3. carrier = HeaderMapCarrier(request.headers_mut())
     propagator.inject(ctx, carrier)        // correlation id, traceparent, whitelist attrs
     if policy.authorization.enabled:
        token_exchange?  exchange(incoming, host) → scoped bearer  (Err ⇒ FAIL CLOSED)
        otherwise?       host ∈ allowed_hosts → raw bearer forward  (else nothing)
  4. execute (+ retry loop: transport errors × idempotent method × try_clone-able, max N)
```

Authorization never rides inside `inject` (core invariant, tested); it flows
only through the gated step-3 branch. Cookies: the reqwest `cookies` feature
is *not compiled in* — the hard rule (ADR-0012 §2) is structural, not
behavioral.

**Status contract:** `send` returns `Ok(Response)` for 4xx/5xx (reqwest
semantics). `response.error_for_status()` or a mapping to
`AppError::Upstream` is the app's call at the edge — the client stays
web-free (ADR-0006 §6).

```rust
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    Invalid(String),                 // request could not be built
    Timeout,                         // is_timeout
    Connect { message: String },     // is_connect
    TokenExchange { message: String }, // fail-closed (see §4)
    Other(#[from] reqwest::Error),   // transparent remainder
}
```

---

## 2. Propagation policy config (ADR-0012 §2)

The policy types **shipped in core** (`rust-boot-core/src/context/propagation.rs`)
and are shared with the web layer — this crate adds no policy types of its
own. Shaped as implemented:

```rust
pub struct PropagationPolicy {
    pub correlation: CorrelationPolicy,   // { enabled: true, source: CorrelationId,
                                          //   echo: true, max_length: 128 }
    pub authorization: AuthorizationPolicy, // { enabled: false, allowed_hosts: vec![] }
    pub tracing: TracingPolicy,           // { enabled: true }
    pub headers: Vec<String>,             // whitelist — empty default
}
// `Enabled` wrapper never shipped: plain `bool` fields with serde defaults.
// `CorrelationSource::TraceId` carries no header of its own — it rides
// inside `traceparent`.
```

Binding these from `context:` config is Increment 10 (autoconfigure);
7 wires the policy **programmatically** (`BootHttpClientBuilder::policy/propagator`).

**Evaluation rules (secure by default, all proven by `tests/`):**

| Rule | Enforcement |
|---|---|
| trace + correlation on by default | `CorrelationPolicy::enabled` / `TracingPolicy::enabled` default true |
| arbitrary headers empty | `headers` default `[]` — verified no attr leaks |
| auth off + empty allow-list | `enabled` still forwards nothing without a listed host (both legs tested) |
| cookies never | reqwest `cookies` feature not compiled — structural |

---

## 3. `ContextCarrier` for `HeaderMap` — resolution

**Shipped as a newtype in the binding crates** (ADR-0016 amendment,
2026-11-25): `rust-boot-web::HeaderMapCarrier<'a>(&'a HeaderMap)` (read-only,
`set` is a deliberate no-op — inbound extraction never mutates) and
`rust-boot-http-client::HeaderMapCarrier<'a>(&'a mut HeaderMap)` (writable).

**Why not `impl ContextCarrier for http::HeaderMap` (ADR-0016's literal
text):** `ContextCarrier` is a `rust-boot-core` trait, so from inside
web/http-client it is a **foreign trait**; implementing it for foreign
`HeaderMap` is the orphan-rule violation ADR-0015 cites as a failure mode.
A direct impl could only live in core — which ADR-0016 itself forbids
(protocol-independent core). The newtype is the only sound shape, and it
also cleanly encodes the inbound/outbound asymmetry (shared vs mutable
borrow).

Behavioral parity (ADR-0016's follow-up: keep the two bindings identical)
is pinned by a test here asserting the same `get` semantics as web's
binding: runtime keys parse to `HeaderName` (invalid ⇒ absent), non-UTF8
values read as absent, and outbound `set` drops invalid names/values
rather than failing the request.

---

## 4. Token exchange vs. raw bearer forwarding

```rust
// rust-boot-http-client/src/token.rs  (shipped)

#[async_trait::async_trait]
pub trait TokenExchanger: Send + Sync + 'static {
    /// Exchange the incoming credential for one scoped to `audience`
    /// (the target host — RFC 8693 shape).
    async fn exchange(&self, incoming: &SecretString, audience: &str)
        -> Result<SecretString, TokenError>;
}
```

| Mode | When | Behavior |
|---|---|---|
| Token exchange (preferred) | exchanger configured **and** `authorization.enabled` | `exchange(incoming, host)` → scoped bearer; the host allow-list is **not required** (audience scoping replaces it) |
| Raw bearer forwarding | no exchanger **and** `authorization.enabled` **and** host ∈ `allowed_hosts` | forward incoming bearer verbatim |
| Neither | default (`enabled: false`) | no `Authorization` header — the master switch gates BOTH modes |

**Fail-closed:** an exchange error returns `ClientError::TokenExchange`
*before the request leaves* — proceeding with partial/absent credentials
produces mysterious downstream 401s; the explicit failure is auditable.
Proven by test (stub received zero headers on rejected exchange).

`SecretString` is exposed via `ExposeSecret` only at the moment of header
construction and inside the app-provided exchanger; never logged
(ADR-0013).

---

## 5. Decisions log (previously open/proposed, now resolved)

- **`ContextCarrier` for `HeaderMap`** — resolved: newtype bindings per §3,
  with the ADR-0016 amendment recorded.
- **`inject_trace` source** — resolved for 7: from `RequestContext`
  trace/span fields (core's v0.1 `traceparent` fallback). **Completed by
  Increment 8** (plan D2): the web `ContextLayer` overwrites those context
  fields from the active OTel span (`with_trace_ids`), so the client's
  existing ctx-sourced injection is now authoritative with **zero changes
  here** — no direct `tracing-opentelemetry` call path was needed (keeping
  tracing deps out of this crate preserves ADR-0006 §6 isolation).
- **`send` ambient vs explicit** — resolved: **both** shipped
  (`send`/`send_with`); explicit is the documented primary + deterministic
  test seam (ADR-0006 §3).
- **`TokenExchanger` home** — resolved: this crate (outbound-specific;
  core owns contracts, not token machinery).
- **Allowed-host matching** — resolved: **exact** host equality
  (`AuthorizationPolicy::allows_host`), matching core's shipped semantics.
  Suffix/subdomain matching is security-sensitive (suffix traps like
  `evil-example.com` ⊃ `example.com`) and **deferred** until there's a
  concrete need.
- **Retries (not in this LLD; from the 7 plan S5):** opt-in
  (`max_retries`, default 0), transport errors only, idempotent methods
  only, `try_clone`-ability required (streaming bodies are never re-sent);
  HTTP-status retries remain open.
