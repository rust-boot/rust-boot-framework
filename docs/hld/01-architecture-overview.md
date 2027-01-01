# rust-boot High-Level Design — Architecture Overview

**Purpose:** This document establishes the architectural skeleton of rust-boot: what we
are building (and deliberately *not* building), how the Cargo workspace is laid out, how
the crates depend on one another, how the Spring layered model maps onto Rust crates and
traits, and how a single HTTP request flows through the stack. It is the contract that all
per-crate low-level designs must satisfy and that the implementation phase must not
contradict. It assumes the five binding ADRs (`0001`–`0005`) and the analysis docs
(`01`–`04`) as ground truth.

**Feeds into:** every LLD document in `docs/lld/README.md`, most directly
`lld/01-rust-boot-core.md` (context, registry, lifecycle) and
`lld/06-mapping-table.md` (Spring concept → rust-boot equivalent). Crate-specific LLD
references appear inline below.

---

## 1. Design goals

The "why" of rust-boot, in one table. Each goal is a property the *user* experiences, not
an internal implementation detail.

| # | Goal | What it means in practice |
|---|---|---|
| G1 | **Convention over configuration** | A `#[component]` here and a `#[controller]` there is enough; no hand-written wiring map. Zero-config registration is the default experience, mirroring Spring's stereotype scanning. |
| G2 | **Batteries-included starters** | One Cargo feature (`web`, `data-seaorm`, `actuator`) pulls in a coherent, version-tested stack — the Rust equivalent of a Maven/Gradle starter BOM. |
| G3 | **Compile-time safety over runtime magic** | Missing beans, dependency cycles, and unused-capability wiring are *build errors*, not startup exceptions. The framework leverages Rust's type system where Spring leans on reflection. |
| G4 | **Idiomatic Rust, not a transliteration** | We keep Spring's *DX* (declarative wiring, starter composition, centralized error mapping, actuator) but express each mechanism in the idiomatic Rust form (proc macros, traits, `Drop`, tower layers). |
| G5 | **Reuse the mature ecosystem** | We build on axum + tower + tokio (web), SeaORM/sqlx (data), figment (config), tracing/metrics (observability) rather than re-implementing them. rust-boot's value-add is the IoC/auto-configuration core *above* them. |
| G6 | **Production readiness as a first-class concern** | Graceful shutdown, structured tracing, health/metrics endpoints, and type-safe configuration precedence ship as default capabilities, not afterthoughts. |

## 2. Non-goals

What we will **not** build. These are deliberate positions from the analysis
(`03-rust-translation-challenges.md` §12) and the priority table in
`01-spring-boot-inventory.md` — not gaps to be "solved later."

| # | Non-goal | Why it is out of scope |
|---|---|---|
| N1 | **Runtime reflection / dynamic proxies** | Rust has neither; the entire framework is predicated on compile-time codegen (ADR-0001, ADR-0003). |
| N2 | **General AOP pointcuts** (`execution(* com.foo..*(..))`) | No dynamic proxy or runtime codegen exists to intercept arbitrary method calls. Replaced by tower layers, guard types, and function-body macros. |
| N3 | **Hibernate-grade lazy loading / dirty checking** | Requires generated proxies and an identity map + snapshot diffing that no Rust ORM maintains. We expose eager/explicit loading and document N+1 guidance instead of hiding it. |
| N4 | **actix-web / multi-framework or runtime-agnostic abstraction** | ADR-0005 commits permanently to axum + tower + tokio. No parallel web backends, no `async`-trait runtime abstraction. |
| N5 | **Full Spring Security parity / method security (`@PreAuthorize` pointcuts)** | Authentication and per-handler role guards are in scope (ADR-0020); browser session authentication and CSRF are in scope (ADR-0022); arbitrary pointcut interception is proxy territory and stays out (HLD-01 N2). |
| N6 | **SpEL expression language** | Typed, serde-driven configuration replaces string-interpreted expressions. Security predicates remain Rust (`principal.has_any_role(&[…])`), not runtime expressions (ADR-0020). |
| N7 | **Bean scopes beyond singleton + per-request extractors** | Prototype/session/websocket *component* scopes have no clean Rust ownership story; singleton is the default and request-scoped data flows through axum extractors. HTTP session state is not a bean scope: it lives in a `SessionStore` singleton with interior mutability (ADR-0022, ADR-0008). |
| N8 | **Hot reload / devtools-style live restart** | `cargo watch` + existing tooling covers the dev loop; no classloader-restart analogue. |
| N9 | **Field/setter injection** | Constructor injection only; idiomatic and immutability-friendly (ADR-0003). |

---

## 3. Cargo workspace layout

Proposed crate naming: `rust-boot-*`. An umbrella facade crate (`rust-boot-framework`) is the single
dependency a user adds; the rest are internal modules with stable public APIs only where a
crate is intended as an integration surface.

```
rust-boot/
├── rust-boot-framework/        # umbrella facade: prelude, re-exports, #[rust_boot_framework::main]
├── rust-boot-core/             # AppContext, component registry, lifecycle, config binding, RequestContext
├── rust-boot-macros/           # proc macros: #[component], #[controller], #[transactional], #[config]
├── rust-boot-autoconfigure/    # conditional/feature wiring, starter (feature-group) definitions
├── rust-boot-web/              # axum + tower integration (server): routing, extractors, middleware, error mapping
├── rust-boot-http-client/      # outbound client + context propagation (reqwest wrapper)
├── rust-boot-security/         # authentication (Principal/Authenticator, JWT/JWKS), auth extractors
├── rust-boot-observability/    # tracing/logging/OTel, correlation-id attachment
├── rust-boot-data/             # data-access trait boundary (pool + executor/tx), tx guard, repositories
├── rust-boot-data-seaorm/      # SeaORM integration (feature: data-seaorm)
├── rust-boot-data-sqlx/        # sqlx integration (feature: data-sqlx)
├── rust-boot-data-diesel/      # Diesel integration (feature: data-diesel)
├── rust-boot-actuator/         # health / metrics / info endpoints (thin layer over observability)
├── rust-boot-messaging/        # ContextCarrier message binding + dummy loopback + broker adapter (ADR-0031)
├── rust-boot-cache/            # Cache/CacheManager boundary + simple/Moka/Redis/Valkey providers
├── rust-boot-secrets/          # SecretManager boundary over secret-vault (ADR-0030)
├── rust-boot-test/             # test slicing, partial-context harness, mock seams
└── examples/hello-world/       # canonical sample app (not a published crate)
```

| Crate | Purpose | Key dependencies | Starter / feature layer? |
|---|---|---|---|
| **rust-boot-framework** | Umbrella facade. Re-exports the prelude, forwards `#[rust_boot_framework::main]`, and owns the public feature taxonomy (`web`, `data-seaorm`, `data-sqlx`, `data-diesel`, `actuator`, `test`). The only crate end users list in `Cargo.toml`. | all sibling crates (feature-gated, optional) | **Yes** — defines the feature groups |
| **rust-boot-core** | The "ApplicationContext": component registry, wiring graph resolution, singleton ownership, lifecycle (start/stop), config binding entry point, and the request-context model (`RequestContext`, carrier contracts — ADR-0006). | `tokio`, `figment`, `serde`, `tracing`, `inventory`/`linkme` (via macros crate) | No — foundational |
| **rust-boot-macros** | All proc macros and codegen. Generates the per-component registration descriptors and wiring code consumed by core. | `syn`, `quote`, `proc-macro2`, `darling` | No — foundational |
| **rust-boot-autoconfigure** | Conditional wiring ("auto-configuration") expressed as `#[cfg]`-gated module composition; home of the starter→feature mapping and the "missing bean" compile-time checks. | `rust-boot-core`, `rust-boot-macros` | **Yes** — the auto-config engine |
| **rust-boot-web** | axum/tower integration (server only): `#[controller]` → router assembly, DI-injecting extractors, middleware bundles, `ProblemDetail` error mapping, validation glue, `ContextLayer` for incoming header extraction. | `axum`, `tower`, `tower-http`, `tokio`, `http`, `serde_json`, `thiserror`, `validator` | **Yes** — `web` feature |
| **rust-boot-http-client** | Outbound HTTP client (`reqwest` wrapper) that reads `RequestContext` and injects correlation-id / authorized bearer / W3C trace headers per the propagation policy (ADR-0006). Separate from `web` so non-web apps use it. | `reqwest`, `http`, `rust-boot-core`, `rust-boot-observability` | **Yes** — `http-client` feature |
| **rust-boot-security** | `SecurityContext` (typed credentials via `SecretString`), auth extractors (`CurrentUser`/`RequireAuth`), and authentication (ADR-0020, ADR-0022): `Principal`, `Authenticator`, `JwtAuthenticator` (`jwt` / `jwt-jwks` features), browser sessions (`SessionStore`/`SessionAuthenticator`/CSRF under `session`), role guards (`RequireAnyRole`). | `rust-boot-core`, `axum`, `http`; optional `jsonwebtoken`, `reqwest`, `uuid`, `subtle` | **Yes** — `security` feature (`security-jwt`, `security-jwt-jwks`, `security-session` for JWT/session) |
| **rust-boot-observability** | Tracing/logging/OTel integration: per-request spans, correlation-id attachment, redaction. Actuator consumes this. | `tracing`, `tracing-subscriber`, `tracing-opentelemetry`, `opentelemetry`, `rust-boot-core` | **Yes** — `observability` feature |
| **rust-boot-messaging** | The event-side `ContextCarrier` binding — `MessageHeaders`, envelope/handler contracts, publish/consume propagation rules, and a dummy `LoopbackBus` (increment 12) — plus wrapper-only broker adapters per **ADR-0031** / HLD-06 / LLD-12 (proposed, pending review): `MessageTransport` SPI over Kafka/Confluent (`rdkafka`), RabbitMQ (`lapin`), AMQP 1.0/ActiveMQ (`fe2o3-amqp`), Pulsar (`pulsar`) and IBM MQ (`mqi`). No protocol implementation and no broker auto-registration. | `rust-boot-core`; optional broker clients | **Yes** — `messaging` feature (+ `messaging-*` umbrella features) |
| **rust-boot-cache** | Cache abstraction (`Cache`, `CacheManager`, serde `CacheExt`) plus in-memory (`simple`, default), Moka, Redis and Valkey providers; provider is a Cargo feature, `cache.type` selects at runtime (ADR-0028). | `rust-boot-core`, `tokio`, `serde`, `async-trait`; optional `moka`, `redis`, `valkey-glide` | **Yes** — `cache` feature (+ `cache-moka`, `cache-redis`, `cache-valkey`) |
| **rust-boot-secrets** | Secret management boundary: `SecretManager` + `SecretRef` + `SecretsConfig`, `SecretVaultManager` adapter over `secret-vault`, `SecretVaultLifecycle`; env/files base sources and optional AWS/GCP/Azure/Vault providers plus AEAD memory encryption (ADR-0030). | `rust-boot-core`, `secret-vault` (exact pin), `secret-vault-value`, `tokio`, `serde`, `async-trait`, `thiserror`; optional `azure_core`, `aws-sdk-secretsmanager` | **Yes** — `secrets` feature (+ `secrets-aws`, `secrets-gcp`, `secrets-azure`, `secrets-vault`, `secrets-memory-encryption`) |
| **rust-boot-data** | The narrow data-access trait boundary (pool acquisition + executor/tx), the transaction guard type, repository traits, migration glue. **ORM-agnostic.** | `tokio`, `async-trait`, `thiserror` | **Yes** — `data` base (no concrete ORM) |
| **rust-boot-data-seaorm** | SeaORM integration implementing the data boundary; entity repositories, `.find_with_related`, SeaORM transaction guards. | `sea-orm`, `sqlx` (transitive), `rust-boot-data` | **Yes** — `data-seaorm` |
| **rust-boot-data-sqlx** | sqlx integration implementing the data boundary; raw/typed SQL repositories, `sqlx::Pool`/`Transaction` adapters. | `sqlx`, `rust-boot-data` | **Yes** — `data-sqlx` |
| **rust-boot-data-diesel** | Diesel integration (sync-first, async via `diesel-async`); lower priority, parity not guaranteed. | `diesel`, `diesel-async`, `rust-boot-data` | **Yes** — `data-diesel` |
| **rust-boot-actuator** | Operational endpoints only: health groups, metrics export, info, config/environment introspection. A thin layer over `rust-boot-observability`. | `axum`, `metrics`, `metrics-exporter-prometheus`, `rust-boot-core`, `rust-boot-observability` | **Yes** — `actuator` |
| **rust-boot-test** | Test slicing: build a *partial* context (selected features/components, stubbed collaborators), tower `oneshot`/axum test-server helpers, `mockall` seams. Dev-dependency only. | `rust-boot-core`, `tower`, `axum`, `mockall` | Test-support (not a runtime starter) |
| **examples/hello-world** | The canonical app exercising `web` + `data-seaorm` + `actuator`; doubles as the integration fixture. | `rust-boot-framework` (all features) | Example |

> **Version/MSRV note:** the workspace pins one MSRV and one axum/tower/tokio/sqlx/sea-orm
> version line per ADR-0005's follow-up. Feature flags are centralized in the umbrella
> crate's `Cargo.toml` so the taxonomy has a single source of truth (ADR-0001's
> "avoid feature-explosion" risk).

## 4. Crate dependency graph

```mermaid
flowchart TD
    boot["rust-boot-framework<br/>(umbrella facade)"]
    core["rust-boot-core"]
    macros["rust-boot-macros"]
    autoconf["rust-boot-autoconfigure"]
    web["rust-boot-web"]
    hclient["rust-boot-http-client"]
    security["rust-boot-security"]
    observ["rust-boot-observability"]
    data["rust-boot-data"]
    dsea["rust-boot-data-seaorm"]
    dsqlx["rust-boot-data-sqlx"]
    ddiesel["rust-boot-data-diesel"]
    act["rust-boot-actuator"]
    msg["rust-boot-messaging<br/>(carrier binding + broker adapters, ADR-0031)"]
    cache["rust-boot-cache<br/>(simple · moka · redis · valkey)"]
    secrets["rust-boot-secrets<br/>(SecretManager · secret-vault)"]
    sv["secret-vault (external)"]
    test["rust-boot-test"]
    ex["examples/hello-world"]

    boot --> core
    boot --> autoconf
    boot --> web
    boot --> data
    boot --> act
    boot --> cache
    boot -. optional secrets feature .-> secrets

    autoconf --> core
    autoconf --> macros
    autoconf --> cache
    autoconf -. optional secrets feature .-> secrets

    secrets --> core
    secrets --> sv

    core --> macros

    web --> core
    web --> macros
    web --> security
    web --> observ

    hclient --> core
    hclient --> observ

    security --> core

    observ --> core

    data --> core

    dsea --> data
    dsqlx --> data
    ddiesel --> data

    act --> core
    act --> observ

    msg --> core

    cache --> core

    test --> core
    test --> web
    test --> data

    ex --> boot

    style boot fill:#cfe8ff
    style macros fill:#fff3cd
    style msg fill:#f5f5f5
    style test fill:#e6ffe6
```

Reading notes:

- **Acyclic and layered.** Arrows point "down" toward `core`/`macros`; no crate depends
  upward on a starter. `macros` is a leaf (codegen only, never a runtime dependency of
  itself at link time beyond the emitted registrations).
- **`core` is the hub.** Everything that owns or inspects the context (web injection,
  data boundary, actuator introspection) funnels through `rust-boot-core`.
- **Context propagation crates** (`http-client`, `security`, `observability`,
  `messaging`) hang off `core`; `web` consumes `security`/`observability` for the
  inbound path, while `http-client` handles the outbound path (ADR-0006). See
  `04-context-propagation.md`.
- **ORM integrations are siblings, not a hierarchy.** `data-seaorm`, `data-sqlx`,
  `data-diesel` each implement `rust-boot-data`'s boundary; exactly one is compiled per
  app (mutually exclusive features).
- **`test` is deliberately outside the runtime graph** — a dev-dependency that *drives*
  the same core context to build partial slices.

---

## 5. Layered architecture

Spring's layered model (presentation / service / data / infrastructure) maps onto Rust
crates and traits as follows. The key structural difference: there is **no
DispatcherServlet front controller and no dynamic proxy** — the "pipeline" is a typed axum
`Router` + tower layer stack, and the "container" is compile-time-resolved wiring.

| Spring layer | rust-boot home | Rust expression |
|---|---|---|
| **Presentation** (controllers, `@RequestMapping`, `@ControllerAdvice`) | `rust-boot-web` | `#[controller]` attribute → generated axum `Router`; handlers are typed `async fn`s with extractor parameters; error mapping is `IntoResponse` + a tower layer. |
| **Service** (business logic, `@Service`) | `rust-boot-core` | Plain `#[component]` singletons held as `Arc` in the context; constructor-injected via the registry. No framework-specific base class. |
| **Data** (repositories, `@Transactional`, `EntityManager`) | `rust-boot-data` (+ integration) | A narrow `DataAccess` trait boundary (pool + executor/tx), repository traits, and an explicit transaction guard. Concrete ORM behind the boundary. |
| **Infrastructure** (config, pools, observability, migrations) | `rust-boot-core` + `rust-boot-autoconfigure` + `rust-boot-actuator` | `AppContext` owns config (`figment`), lifecycle, and tracing/metrics subscribers; autoconfigure wires the compiled-in capabilities; actuator exposes ops endpoints. |
| **Cross-cutting** (filters, interceptors, advice) | `rust-boot-web` (tower) | tower `Layer`s wrap the router: `tower-http` trace/cors/request-id, a custom error-mapping layer, auth middleware. |

Conceptual context shape (pseudo-code sketch, not a final type):

```
AppContext {
    components:  ResolvedRegistry,   // compile-time-wired singletons (Arc-wrapped)
    config:      Figment,            // merged property sources + precedence
    features:    FeatureSet,         // which starters were compiled in (cfg)
    lifecycle:   LifecycleGraph,     // start/stop hooks in dependency order
}
```

## 6. Request lifecycle

How a request traverses axum → tower → handler → service → repository → DB, and where the
transaction guard lives.

```mermaid
sequenceDiagram
    participant C as Client
    participant R as axum Router
    participant L as tower Layers
    participant H as Handler (#[controller])
    participant S as Service (#[component])
    participant T as Transaction Guard
    participant Repo as Repository (data boundary)
    participant DB as Database

    C->>R: HTTP request
    R->>L: route matched → layer stack (trace/cors/error/auth)
    L->>H: extractors resolve; State<AppContext> → DI injection point
    H->>S: call injected service method (Arc deref)
    S->>T: pool.begin() → explicit guard (owns connection)
    T->>Repo: execute within tx (executor/&mut tx)
    Repo->>DB: SQL / SeaORM query
    DB-->>Repo: rows / entities
    Repo-->>T: result
    T-->>S: commit on Ok; Drop ⇒ rollback on early return/error
    S-->>H: domain result
    H-->>L: IntoResponse (or Err → typed AppError)
    L-->>R: error mapping layer: AppError → HTTP + ProblemDetail
    R-->>C: HTTP response
```

Key observations:

- **DI happens at the extractor boundary.** Handlers receive dependencies through
  `FromRequestParts`/`FromRequest` state (ADR-0005), resolving `Arc` references already
  wired at compile time (ADR-0003). No per-request construction.
- **The transaction guard is a value, not ambient state.** It is created *inside* a
  service or repository, owns the borrowed connection for the duration of its scope, and
  commits explicitly (or rolls back on `Drop`). This is the ADR-0002 supported path; the
  experimental `#[transactional]` macro would replace the explicit begin/commit with a
  task-local ambient executor (flagged experimental, see `02-core-abstractions` and
  `03-web-data-cross-cutting`).
- **Error handling is at the layer, not the handler.** A typed `AppError`
  (`thiserror`-derived) propagates via `Result`; a tower error-mapping layer converts it to
  an HTTP `ProblemDetail` (RFC 7807) response. Panics map to 500 via a catch-unwind layer
  as a safety net only.

---

## 7. ADR → architecture element mapping

Where each binding decision manifests concretely.

| ADR | Decision | Manifests as |
|---|---|---|
| **0001** | Auto-configuration is compile-time | `rust-boot-autoconfigure` + the umbrella's feature taxonomy; `#[cfg(feature=…)]`-gated modules; "missing bean" is a proc-macro build error; the thin runtime registry is only `AppContext`'s component list, config values, and construction order. |
| **0002** | Transactions: guard (supported) + macro (experimental) | `rust-boot-data`'s transaction guard type (stable API); `#[transactional]` in `rust-boot-macros` behind `experimental-transactional` (unstable). |
| **0003** | DI registry is compile-time (greenfield) | `#[component]` macro + distributed static registry (`inventory`/`linkme`) feeding `rust-boot-core`'s graph resolution; missing/cyclic deps = build errors. |
| **0004** | SeaORM default + pluggable data boundary | `rust-boot-data` (narrow pool+executor/tx trait) with `rust-boot-data-seaorm` as the default integration and `data-sqlx`/`data-diesel` as siblings. |
| **0005** | axum + tower + tokio, no abstraction | `rust-boot-web` is a *conventions layer over* axum/tower; extractors are the DI injection seam; cross-cutting = tower layers; tokio is the only runtime. |
| **0020** | Authentication + per-handler authorization (N5 narrowed) | `Principal`/`Authenticator`/`JwtAuthenticator` in `rust-boot-security`; `require_authenticated` middleware; `Principal`/`RequireAnyRole` extractors; exactly one JWT key source from `security.jwt.*`. |
| **0021** | Config-driven log line format (log4j-style patterns) | `observability.log-format`/`log-pattern` on `ObservabilityConfig`; `PatternFormat: FormatEvent` in `rust-boot-observability`; `%X{trace_id}` reads span fields (accepted, not yet built). |
| **0022** | Browser session authentication + CSRF | `SessionStore`/`SessionManager`/`SessionAuthenticator` and `CsrfGuard` in `rust-boot-security` (`session` feature); opaque `HttpOnly` cookie, rotation on login, double-submit CSRF on unsafe methods; cookies never propagated outbound. |

---

## Open Questions

1. **`inventory` vs `linkme`** — ADR-0003 defers this to LLD; it affects linking edge
   cases (doc tests, linker plugins, incremental builds). Resolution belongs in
   `lld/01-rust-boot-core.md`.
2. **The exact boundary of the "thin runtime registry"** — ADR-0001 warns it must not
   silently re-grow into Option B. Precisely which runtime decisions (construction order?
   profile? property overrides?) remain runtime needs a crisp spec in LLD.
3. **Feature-group granularity** — how many starters ship in v1, and whether
   `data-sqlx`/`data-diesel` are v1 or deferred (Diesel is flagged lower priority in
   ADR-0004). Governs the umbrella's public feature surface.
4. **Is `rust-boot-data-diesel` a separate crate or a deferred integration?** Its
   sync-first model may justify folding it into a single-crate integration initially.
5. **How `examples/hello-world` doubles as the CI integration fixture** — do we also ship
   a `rust-boot-test`-based example for slice testing, and where does it live?
   **Answered (increment 12, partially):** the harness is exercised by its own
   test binaries (`rust-boot-test/tests/{core_harness,web_slice}.rs`) plus
   `rust-boot-actuator/tests/*`, which now run on it — so a worked slice example
   exists and is executable in CI. An *app-side* example is still open:
   `examples/web-demo` is a binary crate, so nothing there is importable from
   `tests/`; converting it means a `src/lib.rs` split, queued for increment 13.
