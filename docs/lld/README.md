# LLD — low-level design (per-crate types, traits, mapping tables)

> **Status (2026-12-25, ADR-0030/ADR-0031):** all twelve LLDs exist: `01`–`11` are
> reconciled against shipped code and `12` specifies the implemented messaging broker adapters
> (feature-gated; real-broker tests env-gated). Reconciliations — `01` §1.1 (builder surface,
> increments 6a–12), `02` rewritten to increment 11's as-built shape (TypeId
> conditions, §2.4 link-anchor rule), `03` §8–§9 (increment 5 + 12/13:
> `Injection.type_id`, subset mounting, `ProblemLayer`), `04` (6a guard + R4
> placement + the R5 no-datasource-default split), `05` (increment 10,
> `/beans → /components`), `06` maintained as the mapping table, `07`
> (increments 7 + 11), `08` (increments 8 + 12 messaging contract), `09`
> (authentication: `Principal`/`Authenticator`/JWT/JWKS, ADR-0020; browser
> sessions + CSRF, ADR-0022, §8), `10` (cache boundary/providers, ADR-0028/0029),
> `11` (secret management over `secret-vault`, ADR-0030), `12` (messaging broker
> adapters, ADR-0031 — implemented behind Cargo features).
> ADR range is now **0001..0031** (see the
> [ADR index](../decisions/README.md) and its divergence log).
> Where an LLD sketch predates a revision — most notably the pre-TypeId
> `FeatureSet` / name-keyed registry in `01` §1 — the reconciliation section is
> authoritative, not the sketch.

The low-level design proposes the concrete Rust types, traits, and signatures behind
every key abstraction in rust-boot. Types are canonical across docs (`AppContext`,
`RequestContext`, `DataAccess`, `Inject<T>`, `ComponentDescriptor` appear identically
wherever referenced). Anything not settled by an ADR is marked **proposed** (with a
one-line rationale) or **provisional** (among reasonable options).

## Reading order

1. **`01-rust-boot-core.md`** — `AppContext`, singleton store, `ComponentDescriptor` + linkme slices, compile-time graph validation contract, `Lifecycle`, `RequestContext`/`SecurityContext`/`BootTask`/`ContextPropagator`/`ContextCarrier`, `SecretString`. *Read first: defines the canonical types everything else references.*
2. **`02-rust-boot-autoconfigure.md`** — feature→crate taxonomy, starters as Cargo features, `#[cfg]` gating, `AutoConfigureModuleDescriptor` (missing-bean check), figment config model + precedence + `#[config]`.
3. **`03-rust-boot-web.md`** — `#[controller]` → axum `Router`, `Inject<T>` extractor + startup validation, layer stack, `ContextLayer`, `AppError`/`ProblemDetail`, validation glue.
4. **`04-rust-boot-data.md`** — `DataAccess` boundary, transaction guard + Drop-rollback, repository trait + SeaORM finders, migrations, the `#[transactional]` body-rewrite contract.
5. **`05-rust-boot-actuator.md`** — `/actuator/*` endpoints, `HealthIndicator` + slice registration, descriptor-slice introspection (`/components`).
6. **`06-mapping-table.md`** — Spring concept → rust-boot equivalent, with status + ADR/HLD refs. *The Rosetta stone; consult for scope honesty.*
7. **`07-rust-boot-http-client.md`** — `BootHttpClient`, propagation policy evaluation, `ContextCarrier` for `HeaderMap` resolution, token exchange vs. raw bearer.
8. **`08-rust-boot-observability.md`** — tracing/OTel pipeline, span-field contract, correlation-source resolution, redaction rules, messaging carrier note.
9. **`09-rust-boot-security.md`** — extraction vs. authentication vs. authorization, `Principal`/`Role`, `Authenticator`/`JwtAuthenticator` (JWT/JWKS), `require_authenticated` + `RequireAnyRole`, 401/403 split (ADR-0020); session cookies/`SessionStore` + CSRF (ADR-0022, §8).
10. **`10-rust-boot-cache.md`** — `Cache`/`CacheManager`/`CacheExt`, `cache.*` config, simple/Moka/Redis/Valkey/no-op providers, auto-configuration back-off (ADR-0028).
11. **`11-rust-boot-secrets.md`** — `SecretManager`/`SecretRef`/`SecretString`, `secrets.*` config, `secret-vault` adapter (type erasure, lazy init, providers, encryption, refresh), `SecretVaultLifecycle`, auto-configuration back-off (ADR-0030).
12. **`12-rust-boot-messaging.md`** — messaging transport SPI, capabilities, automatic/manual acknowledgement, retry/DLQ, provider selection, config, per-broker mapping (ADR-0031).

## One-line summary of each doc

| Doc | One-liner |
|---|---|
| `01-rust-boot-core.md` | The compile-time registry + thin runtime context + request-context model — the foundation. |
| `02-rust-boot-autoconfigure.md` | Starters as feature groups; `#[cfg]` selects code, figment supplies values. |
| `03-rust-boot-web.md` | axum+tower conventions: controllers, `Inject<T>`, layers, `ProblemDetail` (+ `ProblemLayer` normalization, §5.5). |
| `04-rust-boot-data.md` | Narrow `DataAccess` boundary, transaction guard, repositories, `#[transactional]` contract. |
| `05-rust-boot-actuator.md` | Health/info/metrics/env/components endpoints over the descriptor slice (the Spring `beans` counterpart, named `/components`). |
| `06-mapping-table.md` | Spring → rust-boot equivalence table with status + refs. |
| `07-rust-boot-http-client.md` | Outbound client: policy-driven propagation of correlation/auth/trace. |
| `08-rust-boot-observability.md` | tracing/OTel span contract, correlation resolution, redaction, messaging carrier binding (§4). |
| `09-rust-boot-security.md` | Authentication in `rust-boot-security`: `Principal`/`Role`, `Authenticator` + `JwtAuthenticator` (JWT/JWKS), session cookies/CSRF, role guards, 401/403 discipline. |
| `10-rust-boot-cache.md` | Cache boundary + provider matrix (simple/Moka/Redis/Valkey), `cache.*` config, autoconfigure back-off. |
| `11-rust-boot-secrets.md` | Secret boundary over `secret-vault`: `SecretManager`/`SecretRef`, `secrets.*`, lazy vault init, provider/encryption features, refresh lifecycle, autoconfigure back-off. |
| `12-rust-boot-messaging.md` | Messaging boundary: transport SPI, capabilities, auto/manual acknowledgement, retry/DLQ, provider selection, per-broker mapping (ADR-0031). |

## Cross-doc type index (canonical definitions)

| Type | Defined in |
|---|---|
| `AppContext`, `ContextBuilder`, `ComponentDescriptor`, `Dependency`, `Lifecycle`, `ContextError` | `01` (note: the sketch's `FeatureSet`, named `SingletonKey`, `GraphError` and `ConfigProviderDescriptor` never shipped — `TypeId`-only keys, `ContextError`, `ConfigComponentDescriptor`; see `01` §1.1) |
| `Store` (private), `Exclusion` (private), `HEALTH_INDICATORS` slice | `01` internals |
| `RequestContext`, `RequestContextBuilder`, `ContextMetadata`, `ContextAttributes`, `SecurityContext`, `ContextId`, `ContextPropagator`, `ContextCarrier`, `DefaultPropagator`, `PropagationPolicy`, `CorrelationPolicy`, `CorrelationSource`, `AuthorizationPolicy`, `TracingPolicy` | `01` (there is no `ContextKey`/`CorrelationId`/`TraceId`/`SpanId` newtype: ids are `String`, `ContextId` is the one newtype) |
| `BootTask`, `current_context`, `with_context` | `01` §4, `rust-boot-core/src/context/task_local.rs` |
| `Config`, `ConfigBuilder`, `ConfigComponentDescriptor`, `config_component_descriptors` | `01` §5 + `02` §3 |
| `AutoConfigureModuleDescriptor`, `AUTOCONFIGURE_MODULES`, `condition::<T>()` | `01` (types) / `02` §2.1 (semantics, as-built) |
| `ControllerDescriptor`, `Injection` (with `type_id`), `Inject<T>`, `AppError`, `ProblemDetail`, `FieldError`, `AppState`, `Validated<T>`, `WebError`, `CONTROLLERS`, `ProblemLayer` | `03` |
| `DataAccess`, `TxState`, `CrudRepo`, `Migrator`, `DataConfig`, `MigrationLifecycle` | `04` |
| `Health`, `ComponentHealth`, `HealthIndicator`, `HealthIndicatorDescriptor`, `HealthGroup` | core `health` module (specified in `05` §2); endpoints + `AppInfo` in `05` |
| `BootHttpClient`, `Outbound`, `TokenExchanger`, `TokenError`, `ClientError`, `HeaderMapCarrier` | `07` |
| `ObservabilityConfig`, `init`, `install_recorder`, `request_span`, `current_trace_ids`, `prometheus_scrape`, redaction helpers | `08` |
| `SecurityContext` (core-owned), `Bearer`, `RequireAuth`, `CurrentUser` | core + `rust-boot-security`; extraction scope in `06`/HLD-01 N5 |
| `Principal`, `Role`, `RoleError`, `Authenticator`, `AuthError`, `RequireAnyRole`, `RoleSet`, `require_authenticated`, `JwtConfig`, `JwtAuthenticator`, `JwksSource`, `HttpJwksSource` | `09` (ADR-0020) |
| `Session`, `SessionStore`, `InMemorySessionStore`, `SessionError`, `SessionConfig`, `SessionCookieConfig`, `SessionManager`, `SessionAuthenticator`, `CsrfConfig`, `CsrfGuard`, `CsrfInitError`, `SameSite`, `require_csrf` | `09` §8 (ADR-0022) |
| `MessageHeaders`, `MessageEnvelope`, `MessageHandler`, `MessageError`, `LoopbackBus`, `publish_headers`, `consume_context` | `08` §4 (note) + increment-12 code; broker extensions in `12` |
| `MessageTransport`, `MessagingCapabilities`, `ConsumeOptions`, `Subscription`, `MessageTransportExt`, `AcknowledgementMode`, `DeliveryMetadata`, `Acknowledger`, `ReceivedMessage`, `DeliveryHandler`, `RetryPolicy`, `DeadLetterPolicy`, `MessagingProvider`, `transport_from_config`, `KafkaTransport`, `RabbitMqTransport`, `AmqpTransport`, `PulsarTransport`, `IbmMqTransport` | `12` (ADR-0031) |
| `Cache`, `CacheManager`, `CacheExt`, `CacheError`, `CacheConfig`, `CacheProvider`, `DefaultCacheManager`, `CacheFactory`, `SimpleCache`, `MokaCache`, `RedisCache`, `ValkeyCache`, `NoOpCacheManager`, `cacheable`, `cache_put`, `cache_evict` | `10` (ADR-0028, ADR-0029) |
| `SecretManager`, `SecretRef`, `SecretVaultManager`, `SecretsConfig`, `SecretProvider`, `SecretEncryption`, `SecretError`, `SecretVaultLifecycle`, `InMemorySecretManager` | `11` (ADR-0030) |
| `TestApp`, `TestServer`, `TestRequest`, `TestResponse`, `test_config`, `isolated_config`, `HarnessError` | increment-12 harness (specified in HLD-03 §6.1; no dedicated LLD) |
