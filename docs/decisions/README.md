# Architecture Decision Records (ADR)

One file per significant design choice. Naming: `NNNN-title-with-dashes.md`.

Every decision below is **accepted** and **implemented or explicitly deferred**;
where shipped code diverged from the accepted text, the amendment or
implementation note lives *in the ADR itself* and is listed in
[Divergence log](#divergence-log-amendments--implementation-notes) — an ADR that
silently drifts from the code is worse than no ADR.

- **31 ADRs**: 30 accepted, 1 proposed for design review (0031 messaging broker adapters), dated 2026-11-21 → 2026-12-25.
- 5 carry amendments/notes that changed the decision's *shape* (0008, 0016, 0017, 0013, 0020).
- 1 is accepted-but-unbuilt (0018: the flag exists, the macro is deferred to 6b).
- 1 is proposed and not implemented (0031: messaging broker adapters; pending review).

## Index by theme

### Foundation — what kind of framework this is

| # | Decision | Locks down | Shows up in code as |
|---|---|---|---|
| [0001](0001-auto-configuration-is-compile-time.md) | Auto-configuration is a compile-time concern (Cargo features + `cfg`) | "Starter" = feature group; conditional wiring = `#[cfg]` module composition; runtime decides *values*, never *which code exists* | `rust-boot-framework/Cargo.toml` features, `rust-boot-autoconfigure` modules, `compile_error!` data exclusions |
| [0005](0005-web-substrate-axum-tower-tokio.md) | Web substrate: axum + tower + tokio (commit, do not abstract) | No web-framework abstraction layer | `rust-boot-web`, `ContextLayer`, `build_root_router` |
| [0007](0007-distributed-registration-linkme.md) | Distributed registration via `linkme` | All registration is linkme slices with `__private` path redirects | `COMPONENTS`, `CONFIG_COMPONENTS`, `CONTROLLERS`, `HEALTH_INDICATORS`, `AUTOCONFIGURE_MODULES` |
| [0014](0014-graph-validation-two-tier.md) | Graph validation: compile-time where possible, mandatory startup backstop | Duplicate/missing/cycle checked once, deterministically, before construction | `AppContext::assemble` (and exclusions flow through the *same* pass) |

### Dependency injection & the registry

| # | Decision | Locks down | Shows up in code as |
|---|---|---|---|
| [0003](0003-di-registry-is-compile-time.md) | DI is resolved at compile time | Greenfield registry (not `shaku`); no runtime container | `#[component]`, constructor injection, `Inject<T>` |
| [0008](0008-runtime-singleton-store.md) | Runtime singleton store: `TypeId`-keyed Arc map | Store is internal + write-once; introspection reads descriptors, never downcasts instances. **Amended 2026-11-23: qualifier dimension removed — `TypeId` is the only identity** | `Store`, `AppContext::get::<T>()`, `/actuator/components` |
| [0011](0011-handler-di-inject.md) | Handler DI: `Inject<T>` single-wrap, explicit marker | No nested inject sugar; edges validated at startup | `rust_boot_web::Inject`, `validate_controllers` |
| [0019](0019-trait-object-di-seam-register-dyn-get-dyn.md) | Trait-object DI seam (`register_dyn`/`get_dyn`) | Builder-time trait objects live in a disjoint map keyed by the trait object's `TypeId` — the mock seam | `ContextBuilder::register_dyn`, `Inject<dyn Trait + Send + Sync>`, `TestApp::replace_dyn` |
| [0015](0015-transaction-guard-txstate.md) | Transaction guard: shared `TxState<D>` in `rust-boot-data` | Integrations construct the guard; they do not define their own | `TxState<D: DataAccess>`, `SeaTx`, `SqlxTx` |

### Data

| # | Decision | Locks down | Shows up in code as |
|---|---|---|---|
| [0004](0004-orm-seaorm-default-pluggable.md) | ORM: SeaORM default, pluggable data-access abstraction | One default, no leaky multi-ORM surface | `DataAccess`, `CrudRepo`, `Migrator` |
| [0010](0010-dataaccess-owned-tx-no-gat.md) | `DataAccess`: owned `Tx` + `&mut` threading, no GAT | Marker structs per backend (`SeaOrm`, `Sqlx<DB>`) with associated begin/commit/rollback | `rust-boot-data/src/lib.rs`, `SeaTx` |
| [0017](0017-data-starters-parity-v1.md) | Data starter parity: sqlx + diesel ship in v1 alongside SeaORM | All three starters exist as crates. **Sequencing amended 2026-11-25: seaorm + sqlx in 6a, diesel re-sequenced (still stub)** | `data-seaorm`, `data-sqlx`, `data-diesel` (stub, `publish = false`) |
| [0002](0002-transactions-guard-plus-experimental-macro.md) | Transactions: explicit guard (supported) + `#[transactional]` (experimental) | Guard is the primary API; macro is opt-in experimental | `TxState` shipped; macro see 0018 |
| [0018](0018-transactional-macro-v1.md) | `#[transactional]` body-rewrite macro built in v1 (experimental) | Macro rewrites the body; no ambient executor | **Not built.** `experimental-transactional` feature exists in `rust-boot-macros` + umbrella but gates no code; deferred to 6b |

### Web & outbound HTTP

| # | Decision | Locks down | Shows up in code as |
|---|---|---|---|
| [0025](0025-incoming-request-deadline.md) | Incoming request deadline: `server.request-timeout-ms` | Opt-in (absent/`0` = none); `RequestTimeoutLayer` inside `ContextLayer`, outside the router; expiry = 504 `problem+json` and the handler future (with its downstream calls) is dropped; no hyper connection timeouts via `axum::serve` | `RequestTimeoutLayer`, `ServerConfig`, `AppError::Timeout` |
| [0026](0026-named-http-clients-transport-config.md) | Named HTTP clients + configurable transport attributes | `HttpClientSettings` is the single attribute vocabulary; per-field inheritance; named clients live in an `HttpClients` registry because TypeId DI has no qualifiers; TLS trust/danger flags are never config; the framework retry loop is the only retry config surface | `HttpClientSettings`, `HttpClients`, `HttpConfig.clients`, a second autoconfigure module |
| [0027](0027-named-clients-own-tls-material.md) | Named downstream clients own base URL and TLS material | A named client is `base-url` + `settings` + optional `client-cert`/`client-key`/`ca-cert` **file paths** (parsed at startup, never inline); `HttpClients::get(name)` returns a `HttpClient` handle with verb helpers so app code never hand-plumbs propagation; relative paths resolve against `Config::dir()` | `NamedClientConfig`, `HttpClient`, `BootHttpClientBuilder::{identity_pem,add_root_certificate_pem}`, `Config::dir` |

### Request context, propagation & security

| # | Decision | Locks down | Shows up in code as |
|---|---|---|---|
| [0006](0006-request-context-propagation.md) | Request context & cross-boundary propagation | Three separated concepts (context / carrier+propagator / task-local); capability crates split out of web | `RequestContext`, `ContextCarrier`, `DefaultPropagator`, `with_context` |
| [0009](0009-boottask-propagation-transactional-verdict.md) | Child-task propagation via `BootTask`; ambient-executor idea dropped | `BootTask::spawn` propagates context, plain `tokio::spawn` does not | `rust-boot-core/src/task.rs`, `BootTask` |
| [0012](0012-correlation-source-propagation-defaults.md) | Configurable correlation source + propagation defaults | Secure-by-default: metadata on, credentials/cookies off, whitelist empty | `PropagationPolicy`, `ContextConfig` (`#[config(prefix = "context")]`) |
| [0016](0016-contextcarrier-http-independent.md) | `ContextCarrier` is HTTP-independent | Core stays HTTP-free. **Amended 2026-11-25: bindings ship as newtypes** (`HeaderMapCarrier`), since a direct impl would be an orphan violation | `carrier.rs` in web/http-client, `MessageHeaders` in messaging |
| [0013](0013-secretstring-secrecy-crate.md) | `SecretString` via the `secrecy` crate | No hand-rolled secret wrapper. **Note 2026-11-26: two factual corrections** — `SecretString` *is* `Clone`; the real leak guard is `!Serialize` | `SecurityContext`, `SerializableSecret`, `/actuator/env` redaction |
| [0020](0020-authentication-principal-jwt.md) | Authentication: `Principal` + `Authenticator` + `JwtAuthenticator` (feature `jwt`/`jwt-jwks`) | **Amends N5:** authentication and per-handler role guards are in scope; pointcut method security stays out. Exactly one key source (`jwks-url` \| `public-key` \| `secret`), alg allow-list, `none` rejected, 401 ≠ 403 | `Principal`, `Role`, `Claims`, `Authenticator`, `RequireAnyRole`, `require_authenticated`, `JwtConfig` |
| [0022](0022-session-cookie-auth-csrf.md) | Browser session authentication + CSRF (feature `session`) | Opaque 244-bit server-side session ids in an `HttpOnly` cookie, pluggable `SessionStore` via `register_dyn`, rotation on login, double-submit CSRF on unsafe methods, 401 ≠ 403, cookies never propagated | `SessionStore`, `InMemorySessionStore`, `SessionManager`, `SessionAuthenticator`, `CsrfGuard`, `require_csrf` |
| [0023](0023-web-hardening-headers-cors.md) | Web hardening defaults: security headers + declarative CORS | Secure-by-default headers (`nosniff`, `DENY`, HSTS, `no-referrer`, CSP `default-src 'self'`); CORS same-origin unless `security.cors.allowed-origins`; config read from merged `Config` (not a linkme component); `harden_router` applied last | `SecurityHeadersLayer`, `SecurityHeadersConfig`, `CorsConfig`, `harden_router`, `WebError::InvalidConfig` |
| [0024](0024-security-audit-events.md) | Structured security audit events | One target `rust_boot::security::audit`; fixed fields (`event`/`outcome`/`reason`/`subject`/`correlation_id`/`trace_id`); no credential material by construction; stable wire values | `audit::emit`, `AuditEvent`, `AuditOutcome`, `AuthError::code`, `SessionError::code` |

### Caching

| # | Decision | Locks down | Shows up in code as |
|---|---|---|---|
| [0028](0028-cache-abstraction-pluggable-providers.md) | Cache abstraction with pluggable providers (simple, Moka, Redis, Valkey) | Object-safe async `Cache`/`CacheManager` over bytes + serde `CacheExt`; provider is a Cargo feature selected by `cache.type`; auto-config backs off on an app manager and connects remote providers lazily; no `-starter-` crate (ADR-0001); declarative annotations deferred | `rust-boot-cache`, `CacheConfig`, `SimpleCache`, `MokaCache`, `RedisCache`, `ValkeyCache`, `NoOpCache`, umbrella feature `cache` |
| [0029](0029-declarative-cache-macros.md) | Declarative cache macros (`#[cacheable]`, `#[cache_put]`, `#[cache_evict]`) | Body-rewrite macros with an **explicit** `manager = …` expression (no ambient task-local/AOP); `key` is a Rust `Display` expression; fail-open; `all_entries` clears; cache attributes must sit above `#[pre_authorize]`; early returns and stacking order documented | `rust_boot_macros::{cacheable, cache_put, cache_evict}`, `rust_boot_cache::__private` helpers |

### Secrets

| # | Decision | Locks down | Shows up in code as |
|---|---|---|---|
| [0030](0030-secret-manager-secret-vault.md) | Secret management via `secret-vault` in `rust-boot-secrets` | One new boundary crate; secret values never enter `Config`/Figment; `SecretManager` + `SecretRef` + existing `SecretString`; sync build + lazy async init + `Lifecycle` warm-up/refresh; `rust-boot-core` never depends on `secret-vault`; pin `secret-vault =3.4.0`; MSRV 1.94 → 1.99 | `rust-boot-secrets`, `rust-boot-autoconfigure::secrets`, umbrella features `secrets`/`secrets-*` |

### Observability & logging

| # | Decision | Locks down | Shows up in code as |
|---|---|---|---|
| [0021](0021-log-format-patterns.md) | Log line format is configuration: log4j-style patterns over `tracing-subscriber` | No logback XML layer; `FormatEvent` is the seam; parse-once, unknown token = startup error; `%X{field}` is the MDC analogue. **Built 2026-12-18** | `ObservabilityConfig.log_format`/`log_pattern`, `PatternFormat`, `ObservabilityError::BadPattern` |

### Messaging

| # | Decision | Locks down | Shows up in code as |
|---|---|---|---|
| [0031](0031-messaging-broker-adapters.md) | Messaging broker adapters in `rust-boot-messaging` | **Proposed (2026-12-25), pending review.** One boundary crate, no `-core` or per-provider crates; wrapper-only adapters over `rdkafka`, `lapin`, `fe2o3-amqp`, `pulsar`, `mqi` behind Cargo features; keep `MessageEnvelope`/`MessageHandler`; add `MessageTransport` SPI with capabilities, automatic + manual acknowledgement, shared retry/DLQ policy, `as_any` provider extensions and explicit `transport_from_config`; no broker auto-registration in v1; `Authorization` stripped on `send` as well as `publish_headers` | `rust-boot-messaging` (`transport.rs`, `delivery.rs`, `retry.rs`, `provider.rs`, `broker/*`), umbrella features `messaging-*` |

## Divergence log (amendments & implementation notes)

Recorded in the ADRs; listed here so a reader can see where the code moved on.

| ADR | Change | Date / increment |
|---|---|---|
| 0008 | Qualifier (`&'static str`) dimension removed from singleton keys — `TypeId`-only identity, which also made autoconfigure conditions TypeId-keyed | 2026-11-23, increment 5 refactor |
| 0016 | Header bindings are newtype wrappers (`HeaderMapCarrier<'a>`), not `impl ContextCarrier for HeaderMap` — orphan rule | 2026-11-25, increment 7 |
| 0017 | Diesel starter re-sequenced *within* v1 (still an ADR-0017 commitment, not a rejection) | 2026-11-25 |
| 0013 | `secrecy 0.10`'s `SecretString` implements `Clone` (contrary to the original rationale); discipline is redaction + `!Serialize`, not non-clonability | 2026-11-26, increment 9 |
| 0012 | Shipped config path nests correlation *inside* the policy: `context.propagation.correlation.*`, bound by one `ContextConfig` struct | 2026-11-28, increment 11 |
| 0006 | `rust-boot-messaging` ships the contract (`MessageHeaders`, publish/consume, `LoopbackBus`); the credential rule now also covers the *inbound* direction; the broker-adapter ADR is now ADR-0031 (proposed) | 2026-11-28, increment 12; 2026-12-25 ADR-0031 |
| 0018 | Accepted but unbuilt: the feature gate exists, the macro does not (deferred to 6b) | 2026-11-28, increment 13 audit |
| 0020 | N5 narrowed, not removed: authentication (`Principal`/`Authenticator`/`JwtAuthenticator`) and per-handler role guards ship; pointcut-style method security remains out of scope | 2026-12-13, authentication increment |
| 0020 | Opt-in request-local principal (`with_principal`) + method-level `#[pre_authorize]` body guard, so service signatures need no `&Principal`; the propagated `SecurityContext` is unchanged | 2026-12-13, sample parity |
| 0020 | `Principal` carries optional verified `Claims` (session/opaque tokens keep `None`); `sub` is mirrored into the map; claim logging is redacted by default and configurable via `loggable-claims`/`sensitive-claims` | 2026-12-21, claims amendment |
| 0026 | TLS material is configurable for named clients as **file paths** (`client-cert`/`client-key`/`ca-cert`, parsed at startup); defaults may also be written under `http-client.settings`, with the flat spelling kept as a legacy base | 2026-12-23, ADR-0027 |

## Status vocabulary

- **proposed** — under discussion; do not build against it.
- **accepted** — decided and binding.
- **accepted (amended …)** — changed after implementation reality; the amendment section in the file is authoritative.
- **superseded by NNNN** — replaced; both files remain, the newer wins.

---

## Template

Use `NNNN-title-with-dashes.md` for each decision file.

```markdown
# NNNN. Title

- **Status:** proposed | accepted | superseded by NNNN
- **Date:** YYYY-MM-DD

## Context
What forces are in play; the problem being solved.

## Decision
The change we're making.

## Consequences
What becomes easier/harder; risks; follow-ups.
```
