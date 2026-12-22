# 0026. Named HTTP clients and configurable transport attributes

- **Status:** accepted
- **Date:** 2026-12-23
- **Builds on:** ADR-0006 (outbound client + context propagation), ADR-0012 (propagation policy), ADR-0016 (`ContextCarrier` bindings), ADR-0008 (TypeId-only DI identity), ADR-0014 (fail-fast startup).
- **Uses:** `reqwest::ClientBuilder` (workspace pin `reqwest = "0.12"`), `rust-boot-core` configuration (`Config::extract_prefix`), the autoconfigure module machinery (ADR-0001/0007).

## Context

`rust-boot-http-client` shipped `BootHttpClient` with a small builder (`timeout`, `connect_timeout`, `user_agent`, `max_retries`, `retry_base_delay`) and the `http-client.*` config section exposed only four keys (`timeout-ms`, `connect-timeout-ms`, `max-retries`, `user-agent`). Applications with several downstreams have no way to say "payments gets 1.5 s, inventory gets 4 s, everything else 5 s" in `application.yml`, and pool/TCP/HTTP-2 behaviour is not configurable at all.

Two structural facts constrain the design:

1. **DI is TypeId-keyed** (ADR-0008): two `BootHttpClient` instances of the same concrete type are a startup `ContextError::Duplicate`. Named beans/qualifiers do not exist.
2. **`HttpConfig` is `#[config(prefix = "http-client", strict)]`**: it uses `deny_unknown_fields`, so nested per-client keys cannot be added under `http-client.*` without declaring them. Worse, the module's extraction used `unwrap_or_default()`, so an unknown key silently reverted the *entire* section to defaults.

reqwest 0.12 also exposes a much larger connection surface than the four shipped keys: total/connect/read timeouts, pool idle timeout and size, TCP keep-alive (duration, interval, retries), `TCP_NODELAY`, HTTP/2 keep-alive, protocol selection, redirect policy, referer, user agent, plus its own protocol-retry policy. "Expose everything" cannot mean "expose the TLS trust store and `danger_accept_invalid_certs`" — those are deployment identity and safety decisions, not transport tuning.

## Decision

### 1. One attribute vocabulary: `HttpClientSettings`

A reusable serde struct in `rust-boot-http-client` (`config.rs`) holds every config-exposed transport attribute:

| Group | Config key | reqwest method | reqwest default |
|---|---|---|---|
| Deadline | `timeout-ms` | `timeout` | none |
| | `connect-timeout-ms` | `connect_timeout` | none |
| | `read-timeout-ms` | `read_timeout` | none |
| | `pool-idle-timeout-ms` | `pool_idle_timeout` | 90 s |
| | `http2-keep-alive-timeout-ms` | `http2_keep_alive_timeout` | disabled |
| Pool / socket | `pool-max-idle-per-host` | `pool_max_idle_per_host` | `usize::MAX` |
| | `tcp-keepalive-ms` | `tcp_keepalive` | not set |
| | `tcp-keepalive-interval-ms` | `tcp_keepalive_interval` | not set |
| | `tcp-keepalive-retries` | `tcp_keepalive_retries` | not set |
| | `tcp-nodelay` | `tcp_nodelay` | `true` |
| | `http2-keep-alive-interval-ms` | `http2_keep_alive_interval` | disabled |
| | `http2-keep-alive-while-idle` | `http2_keep_alive_while_idle` | `false` |
| Protocol | `http-version` (`auto`\|`http1`\|`http2`) | `http1_only()` / `http2_prior_knowledge()` / neither | auto |
| Policy | `max-redirects` (`0` = none) | `redirect(Policy)` | 10 |
| | `referer` | `referer` | `true` |
| | `user-agent` | `user_agent` | none |
| Framework retry | `max-retries` | (framework loop, not reqwest) | 0 |
| | `retry-base-delay-ms` | (framework loop) | 100 ms |

Rules:
- Field names stay snake_case (the primary serde key, so env overrides keep working: `TIMEOUT_MS` → `timeout_ms`), with kebab-case aliases for YAML/TOML.
- Every duration is milliseconds; **`0` means "unset"** (reqwest/serde default applies). No accidental immediate-fire timeout.
- `http-version` is one enum because `http1_only` and `http2_prior_knowledge` are mutually exclusive.
- `deny_unknown_fields` on the settings struct: a typo is a startup error, not a silent no-op.

### 2. Backward-compatible `HttpConfig` + a named-client map

```yaml
http-client:
  timeout-ms: 5000                 # default client AND base for named clients
  clients:
    payments: { timeout-ms: 1500, max-retries: 1 }
    inventory: { timeout-ms: 4000 }
```

- The existing top-level keys keep their meaning and spelling.
- `clients: BTreeMap<String, HttpClientSettings>` is a declared field, so `strict` keeps working.
- **Inheritance is per field**: a named client's unset field takes the top-level value (`override.or(base)`). `payments` above gets a 5 s connect timeout if the top level sets one.
- Named-client settings cannot use `#[serde(flatten)]` for the defaults: serde does not support `deny_unknown_fields` together with flatten. The top-level fields are duplicated in `HttpConfig` and converted mechanically to `HttpClientSettings`.

### 3. Named clients live in an `HttpClients` registry

Because DI cannot hold two `BootHttpClient`s (ADR-0008), named clients are one component:

```rust
#[derive(Clone, Default)]
pub struct HttpClients(BTreeMap<String, Arc<BootHttpClient>>);
// get(name) -> Option<Arc<BootHttpClient>>, names(), iter()
```

- The default `BootHttpClient` stays a separate leaf with its existing back-off semantics.
- App code uses `Inject<HttpClients>` and looks up by name; no qualifiers are reintroduced.
- Two autoconfigure modules: the existing default module (backs off on `BootHttpClient`) and `http-client-named` (backs off on `HttpClients`, registers nothing when the map is empty).

### 4. Attribute disposition

- **Config-exposed:** the table in §1.
- **Programmatic only:** `local_address`, `interface`, `proxy`/`no_proxy`, `unix_socket`, `connector_layer`, `connection_verbose`, `retry(reqwest::retry::Builder)`, HTTP/2 window/frame tuning, `http09_responses`, HTTP/1 response-parsing toggles, `default_headers`. These are deployment identity, advanced tuning, or owned by other framework layers (headers belong to the propagation policy).
- **Never via config:** TLS identity and root certificates/CRLs, `danger_accept_invalid_certs`, `danger_accept_invalid_hostnames`, TLS version bounds, `tls_sni`, TLS backend selection, cookie store (not compiled in by policy, ADR-0006/0012). A config file must not be able to disable certificate validation.
- **Platform-gated:** `tcp_user_timeout` exists only on Linux/Android/Fuchsia and stays out (would not compile on macOS).

### 5. Retry layering

reqwest 0.12 has its own protocol-NACK retry with a token budget, **on by default**. The framework retry loop is separate: transport errors only, idempotent methods only, `try_clone`-gated. Therefore:

- The framework loop remains the only **config** surface (`max-retries`, `retry-base-delay-ms`).
- `max-retries: 0` means "no framework retry", **not** "no retry at all" — documented so nobody reads it as a guarantee.
- `BootHttpClientBuilder::retry(reqwest::retry::Builder)` is the programmatic escape hatch; no config keys are added for it in v1 (avoids double-retry knobs multiplying).

### 6. Fail-fast config binding

`register_default_client` propagates `HttpConfig` extraction errors (`ContextError::Config`) instead of `unwrap_or_default()`. A misspelled `http-client.*` key now aborts startup (ADR-0014) instead of silently discarding the whole section.

### 7. Per-request deadline escape hatch

`Outbound::timeout(Duration)` forwards to `reqwest::RequestBuilder::timeout`, so a single call can be shortened below the client default without building another client.

## Alternatives considered

- **Qualifiers / named beans in DI.** Rejected: ADR-0008 removed the qualifier dimension; reopening it for one client type would fork the registry's identity model. A registry value is the existing TypeId-compatible pattern.
- **One newtype per named client (codegen).** Rejected: names come from runtime config, so newtypes would need a macro over a fixed list or runtime type generation, neither of which this framework does.
- **Expose every `ClientBuilder` method via config.** Rejected: TLS trust material and danger flags are not tuning; config-driven certificate disabling is a vulnerability, not a feature.
- **Drop `strict` and flatten the settings.** Rejected: loses typo detection, and flatten+`deny_unknown_fields` is unsupported by serde anyway.
- **Use reqwest's retry policy as the config surface.** Rejected for v1: it retries by protocol class, not idempotence, and stacking two configurable retry loops invites retry storms. Revisit if the framework loop is removed.
- **`HashMap` instead of `BTreeMap`.** Rejected: deterministic iteration for `/actuator/components`-style diagnostics and tests.

## Consequences

**Easier:**
- Per-downstream budgets and pool behaviour from `application.yml`, inheriting sensible defaults.
- One place documents every transport knob and why something is not configurable.
- Bad config fails at startup with a named error.

**Harder / trade-offs:**
- `HttpConfig` duplicates the settings fields (serde limitation), so adding a field touches both structs plus the conversion.
- Named clients are looked up by string at runtime: a typo in `clients.get("payment")` is a `None`, not a compile error. Apps should `expect` once at startup or wrap the registry in their own typed accessor.
- Env override keys for map entries are verbose (`RUST_BOOT_HTTP_CLIENT__CLIENTS__PAYMENTS__TIMEOUT_MS`).
- `max-redirects: 0` disables redirects entirely, which can surprise apps relying on reqwest's default 10.

**Normative rules (do not regress):**
1. Config can never disable TLS verification or install credentials.
2. Named clients inherit per field; unset is not "reset to reqwest default".
3. `0` means unset for every duration key.
4. Malformed `http-client.*` config is a startup error.
5. The default `BootHttpClient` and the `HttpClients` registry back off independently.

## Related

- ADR-0006 / 0012 / 0016: propagation policy and carrier bindings (unchanged).
- ADR-0008: why a registry, not qualifiers.
- ADR-0025: inbound deadline; together they define the deadline budget.
- LLD-07 §6 (attribute inventory and registry), LLD-06 mapping rows, HLD-04 §6.

## Implementation note (2026-12-23)

Shipped:

- `rust-boot-http-client`: `BootHttpClientBuilder` methods for the §1 attributes,
  `HttpVersion`, `Outbound::timeout`, `HttpClientSettings` (`src/config.rs`,
  serde + `merged_over` + `apply`), `HttpClients` (`src/clients.rs`).
- `rust-boot-autoconfigure`: `HttpConfig` carries the same top-level fields plus
  `clients: BTreeMap<String, HttpClientSettings>`, `default_settings()`, and two
  modules (`http-client` order 200 backing off on `BootHttpClient`;
  `http-client-named` order 201 backing off on `HttpClients`). Extraction
  errors propagate as `ContextError::Config`.
- `examples/web-demo/application.yml` exercises a `payments` client and a
  `server.request-timeout-ms`; its tests assert both reach the context.
- Tests: redirect cap, per-request and read timeouts, HTTP/1 selection, settings
  serde/merge/unknown-key, named-client inheritance and back-off, invalid key,
  registry lookup.

