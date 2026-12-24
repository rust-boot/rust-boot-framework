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

---

## 6. Transport configuration & named clients (ADR-0026/0027, implemented 2026-12-23)

> Status: implemented (`HttpClientSettings`, the `HttpClients`/`HttpClient`
> registry, the extra builder methods, TLS material from config paths, and the
> second autoconfigure module).

### 6.1 Config surface

```yaml
http-client:
  # Defaults for the default client AND every named client. `settings:` is the
  # canonical shape; the legacy flat spelling (`http-client.timeout-ms`) still
  # binds as a lower-precedence base (nested wins per field).
  settings:
    timeout-ms: 5000
    connect-timeout-ms: 1000
    read-timeout-ms: 5000
    pool-idle-timeout-ms: 90000
    http2-keep-alive-timeout-ms: 10000
    pool-max-idle-per-host: 32
    tcp-keepalive-ms: 60000
    tcp-keepalive-interval-ms: 30000
    tcp-keepalive-retries: 5
    tcp-nodelay: true
    http2-keep-alive-interval-ms: 30000
    http2-keep-alive-while-idle: true
    http-version: auto               # auto | http1 | http2
    max-redirects: 10                # 0 = never follow redirects
    referer: true
    user-agent: "my-app/1.0"
    max-retries: 0
    retry-base-delay-ms: 100
  clients:
    payments:
      base-url: "http://payments.internal:8080"
      settings: { timeout-ms: 1500, max-retries: 1 }
    inventory:
      base-url: "https://inventory.internal"
      # TLS material is referenced by FILE PATH only, parsed at startup.
      client-cert: "certs/client.crt"
      client-key: "certs/client.key"
      ca-cert: "certs/ca.crt"
      settings: { timeout-ms: 4000 }
```

- Durations are milliseconds; **`0` means "unset"**. Field names are
  snake_case (env: `TIMEOUT_MS`) with kebab-case aliases (YAML/TOML).
- Named `settings` override **per field** over the defaults
  (`override.or(base)`); an unset field is inherited, not reset.
- `client-cert` and `client-key` are configured together; `ca-cert` is
  independent. Relative paths resolve against [`Config::dir`] (beside
  `application.yml`), absolute paths are used as-is.
- Each TLS path field also accepts a secret reference mapping:
  ```yaml
  client-cert:
    secret-ref: client-cert
  client-key:
    secret-ref: client-key
  ca-cert:
    secret-ref: ca-cert
  ```
  `TlsPath::SecretRef` is a locator only; values stay in `rust-boot-secrets`' `SecretManager` (ADR-0030).
  The synchronous auto-configuration module refuses an unresolved secret ref. An application
  resolves them with `resolve_tls_secret_refs(config, &secret_manager).await`, calls
  `build_named_clients(config, &overrides)`, and registers the resulting `HttpClients` as a
  concrete leaf (the `http-client-named` module then backs off).
- `http-version` is one enum because `http1_only` and
  `http2_prior_knowledge` are mutually exclusive.

### 6.2 Types

```rust
// rust-boot-http-client/src/config.rs
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpClientSettings { /* the 18 fields above */ }

impl HttpClientSettings {
    pub fn merged_over(&self, base: &Self) -> Self;       // self wins per field
    pub fn apply(&self, b: BootHttpClientBuilder) -> BootHttpClientBuilder;
}

// rust-boot-http-client/src/clients.rs
#[derive(Clone)]
pub struct HttpClient { base_url: Option<String>, client: BootHttpClient }

impl HttpClient {
    pub fn new(base_url: Option<String>, client: BootHttpClient) -> Self;
    pub fn base_url(&self) -> Option<&str>;
    pub fn client(&self) -> &BootHttpClient;
    /// Absolute URL passes through; otherwise base + path (single slash).
    pub fn url(&self, path: &str) -> String;
    pub fn get(&self, path: &str) -> Outbound<'_>;   // + post/put/patch/delete/head
}

#[derive(Clone, Default)]
pub struct HttpClients(BTreeMap<String, HttpClient>);
impl HttpClients {
    pub fn get(&self, name: &str) -> Option<HttpClient>;
    pub fn names(&self) -> impl Iterator<Item = &str>;
    pub fn iter(&self) -> impl Iterator<Item = (&str, &HttpClient)>;
}

// rust-boot-http-client/src/client.rs
pub enum TlsError { Identity(String), Certificate(String) }
impl BootHttpClientBuilder {
    pub fn identity_pem(self, pem: &[u8]) -> Result<Self, TlsError>;
    pub fn add_root_certificate_pem(self, pem: &[u8]) -> Result<Self, TlsError>;
    pub fn use_rustls_tls(self) -> Self;
}

// rust-boot-autoconfigure/src/http_client.rs
pub struct HttpConfig {
    pub settings: HttpClientSettings,   // canonical defaults
    /* legacy flat mirrors, merged below `settings` */
    pub clients: BTreeMap<String, NamedClientConfig>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsPath {
    Literal(String),
    SecretRef(String),
}

pub struct NamedClientConfig {
    pub base_url: Option<String>,
    pub client_cert: Option<TlsPath>,
    pub client_key: Option<TlsPath>,
    pub ca_cert: Option<TlsPath>,
    pub settings: HttpClientSettings,
}

/// Per-client TLS path overrides (e.g. resolved from rust-boot-secrets at runtime).
pub struct NamedClientTlsPaths {
    pub client_cert: Option<String>,
    pub client_key: Option<String>,
    pub ca_cert: Option<String>,
}

/// Build the named registry from `http-client.clients.*` with per-client TLS
/// path overrides; `Ok(None)` when no clients are configured.
pub fn build_named_clients(
    config: &Config,
    tls_overrides: &BTreeMap<String, NamedClientTlsPaths>,
) -> Result<Option<HttpClients>, ContextError>;

/// Feature `secrets` (ADR-0030): resolve all `TlsPath::SecretRef` entries.
pub async fn resolve_tls_secret_refs(
    config: &Config,
    secrets: &dyn rust_boot_secrets::SecretManager,
) -> Result<BTreeMap<String, NamedClientTlsPaths>, ContextError>;
```

The mirror fields in `HttpConfig` are forced by serde: `deny_unknown_fields`
is incompatible with `#[serde(flatten)]`. `default_settings()` merges the
nested block over the flat ones.

### 6.3 Registration

| Module | Order | Backs off if | Provides |
|---|---|---|---|
| `rust-boot:autoconfigure:http-client` (existing) | 200 | `BootHttpClient` present | the default client from the default settings |
| `rust-boot:autoconfigure:http-client-named` (new) | 201 | `HttpClients` present | the registry, one merged client per `clients.<name>` (base URL + TLS + settings); registers nothing when the map is empty. The module calls `build_named_clients(config, &BTreeMap::new())`; an application that resolves `TlsPath::SecretRef` entries from `rust-boot-secrets` (ADR-0030) calls `resolve_tls_secret_refs` then `build_named_clients` with the resulting `NamedClientTlsPaths` map, registers the returned `HttpClients` as a concrete leaf, and the module backs off. |

`HttpConfig` extraction errors now propagate (`ContextError::Config`) instead
of `unwrap_or_default()`: a misspelled key aborts startup (ADR-0014) instead of
silently reverting the whole section. TLS files that are missing, unreadable or
not valid PEM are startup errors too, naming the path (never the key bytes).

App usage: `Inject<HttpClients>`, then
`clients.get("payments").unwrap().get("/v1/charge").send().await` — propagation
runs inside `Outbound::send`, so no app code touches the propagator. The default
`BootHttpClient` remains a separate TypeId leaf (ADR-0008: no qualifiers).

### 6.4 Attribute inventory (reqwest 0.12)

**Config-exposed** (the §6.1 keys, plus `max-retries`/`retry-base-delay-ms` on
the framework retry loop).

**Configurable as file paths only** (named clients; ADR-0027):
`identity` (`client-cert` + `client-key`), `add_root_certificate` (`ca-cert`).
The PEM bytes are never config values.

**Programmatic only:**

| reqwest method | Why not config |
|---|---|
| `local_address`, `interface` | deployment identity; `interface` is platform-gated |
| `proxy`, `no_proxy` | proxy credentials/URLs are secrets; env proxies already apply |
| `unix_socket`, `connector_layer` | transport replacement, not tuning |
| `connection_verbose` | debugging switch |
| `retry(reqwest::retry::Builder)` | see §6.5 |
| `http2_initial_*_window_size`, `http2_adaptive_window`, `http2_max_frame_size`, `http2_max_header_list_size` | expert HTTP/2 tuning |
| `http09_responses`, HTTP/1 response-parsing toggles | parsing leniency, not transport |
| `default_headers` | headers belong to the propagation policy (ADR-0006/0012) |

**Never via config** (security): `danger_accept_invalid_certs`,
`danger_accept_invalid_hostnames`, TLS version bounds, `tls_sni`, TLS backend
selection; cookie store (not compiled in, ADR-0006/0012). `https_only` may be
promoted later as a hardening flag.

**Platform-gated:** `tcp_user_timeout` (Linux/Android/Fuchsia only) stays out.

### 6.5 Retry layering

reqwest 0.12 retries protocol NACKs with a token budget **by default**
(`ClientBuilder::retry`, `max_retries_per_request` default 2). The framework
loop (§1) is transport-only, idempotent-only and `try_clone`-gated. Therefore
`max-retries: 0` means "no framework retry", not "no retry at all"; the
framework loop stays the only config surface to avoid stacking two configurable
retry loops. `BootHttpClientBuilder::retry` is the programmatic escape hatch.

### 6.6 Per-request deadline

```rust
impl Outbound<'_> {
    /// Per-call deadline, overriding the client default for this request.
    pub fn timeout(self, t: Duration) -> Self;  // reqwest RequestBuilder::timeout
}
```

Useful with ADR-0025's inbound deadline: shorten one call without building a
second client.

### 6.7 Tests

- `max_redirects(0)` does not follow a stub redirect; `limited(1)` follows one.
- `Outbound::timeout` shorter than a slow stub ⇒ `ClientError::Timeout` even
  when the client-level timeout is longer.
- `read_timeout` fires on a stub that drips a body slower than the per-read
  deadline.
- `http_version(Http1)` reaches a plain HTTP/1 stub (the `Http2` prior-knowledge
  path is a builder mapping, not asserted end-to-end against a negotiating server).
- `merged_over` per-field precedence; unknown key rejected; `http-version`
  round-trips.
- `HttpClient::url` joins base + path (single slash), passes absolute URLs, and
  leaves a base-less relative path alone.
- Autoconfigure: named clients get their own base URL; `settings` overrides
  inherit per field; nested `settings:` beats the legacy flat keys; app-registered
  `HttpClients` backs the named module off; app-registered `BootHttpClient` backs
  off only the default module; an invalid named key aborts startup; missing TLS
  files and `client-cert` without `client-key` abort startup; empty `clients` ⇒
  `ctx.get::<HttpClients>()` is `None`.
