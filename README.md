# rust-boot

[![crates.io](https://img.shields.io/crates/v/rust-boot-framework.svg)](https://crates.io/crates/rust-boot-framework)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-framework)](https://docs.rs/rust-boot-framework)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

A Spring Boot-inspired application framework for Rust — bringing the
convention-over-configuration, auto-configuration, and batteries-included
developer experience of Spring Boot to the Rust ecosystem.

> **Status:** Implementation in progress. Increments 1–13 are in place:
> compile-time component registry, lifecycle/bootstrap, request-context
> propagation, figment-based config binding with `#[config]`, an axum web
> layer (`#[controller]`, `Inject<T>`, `ContextLayer`, RFC 7807 errors),
> the data layer (`DataAccess` boundary, `TxState` RAII guard, SeaORM +
> sqlx starters, repositories, startup migrations), the outbound HTTP
> client (`BootHttpClient` with policy-driven context propagation),
> observability (tracing/OTel pipeline, span-field contract, W3C trace
> continuation, metrics recorder, redaction rails), security
> (bearer extractors `Bearer`/`RequireAuth`/`CurrentUser`, plus `Authenticator`,
> `Principal`, `JwtAuthenticator` for JWT/JWKS, `RequireAnyRole`, and
> `#[pre_authorize]`),
> the actuator (`/actuator/{health,info,metrics,env,components}` —
> descriptor-slice introspection, redacted config, health indicator model
> in core), autoconfigure (Cargo-feature-gated default-component modules
> with TypeId back-off and `context:` config feeding web's propagator),
> the **messaging** contract
> (`MessageHeaders: ContextCarrier`, `publish_headers`/`consume_context`,
> `LoopbackBus` dummy — no bearer on an event in either direction, regardless of
> config; no broker yet), and the **test harness** (`TestApp`: isolated config,
> `replace`/`replace_dyn` mock seams, controller-seeded graph slicing;
> `TestServer`: the real layered router in-process, no sockets), secret
> management (`rust-boot-secrets`: `SecretManager`/`SecretRef` over
> `secret-vault`, ADR-0030), and release
> polish (13): dual license files + full crate metadata, MSRV **1.99** pinned
> (required by `secret-vault 3.4.0`), `./ci.sh` as the single definition of green (feature
> matrix, rustdoc under `-D warnings`), every error response normalized to `application/problem+json`
> including axum's own rejections, and `web-demo` split into a library so the
> demo is regression-tested rather than curl-checked. See
> [`progress-plan.md`](https://github.com/rust-boot/rust-boot-framework/blob/main/progress-plan.md)
> for the live plan and roadmap.

## Implemented so far

| Area | What works |
|---|---|
| DI | `#[component]` + `linkme` registry, TypeId-only resolution, startup duplicate/missing/cycle validation, deterministic topological construction, `#[component]`-independent `register_dyn`/`get_dyn` trait-object seam (ADR-0019) |
| Autoconfigure | `#[cfg(feature)]`-gated modules emit `AutoConfigureModuleDescriptor`s into a core slice, evaluated in `build()` by TypeId conditions (`provides`/`requires`/`backs_off_if_present`, `(order,name)` sort) before the same graph validation — `@ConditionalOnMissingBean` analogue with no second container. Shipped modules: default `BootHttpClient` (policy from `context:` config), `cache` (simple/Moka/Redis/Valkey manager), and `secrets` (lazy `SecretVaultManager`, order 50). `compile_error!` for two `data-*` starters. Cross-rlib slice entries need a binary `#[used]` anchor (LLD-02 §2.4) |
| Lifecycle | `Lifecycle` hooks, ordered start / reverse stop with rollback, graceful Ctrl-C shutdown |
| Bootstrap | `#[rust_boot_framework::main]`, `run()` / `run_with(builder, …)` — the generated entry point returns `std::process::ExitCode` (never `process::exit`), so the runtime and any still-pending task state are dropped on failure |
| Config | figment merge (`application.toml`/`application.yml` → profile files → programmatic → env → CLI), `#[config(prefix = "…")]` structs injected as `Arc<T>`; kebab aliases on `#[config]` fields (nested serde types follow their own attributes — see `docs/lld/02` §3) |
| Context | `RequestContext`, `SecurityContext` (`secrecy`), task-local scope, `BootTask` child-task propagation, protocol-independent carrier/propagator contracts |
| Web | `#[controller]` → axum `Router`, `Inject<T>` (concrete + `dyn Trait`), correlation-only `ContextLayer`, `AppError` → RFC 7807 `problem+json`, `Validated<T>` body validation, startup DI validation (ADR-0011) |
| Data | `DataAccess` owned-`Tx` boundary (no GAT, ADR-0010), shared `TxState` guard with RAII rollback (ADR-0002/0015), `SeaORM` + `sqlx` starters (Diesel re-sequenced, ADR-0017), generic `SeaCrudRepo` over the `CrudRepo` seam, startup migrations behind `data.migrate_on_start` (LLD-04 §4) |
| HTTP client | `BootHttpClient` (reqwest wrapper) with the same `DefaultPropagator` policy inbound+outbound: correlation/trace on by default, whitelist attrs, bearer only via host allow-list or `TokenExchanger` (fail-closed), cookies structurally never, opt-in idempotent transport retries, fluent `Outbound` send (LLD-07, ADR-0006/0012) |
| Caching | `rust_boot_cache` (ADR-0028/0029): object-safe async `Cache`/`CacheManager` over byte values with a serde `CacheExt` (`get_json`/`put_json`/fail-open `get_or_load`) and body-rewrite `#[cacheable]`/`#[cache_put]`/`#[cache_evict]` (explicit `manager = …`, `key` expression, `ttl_secs`, `all_entries`); one manager per provider — `simple` bounded in-memory (default), `moka`, `redis` (reconnecting `ConnectionManager`), `valkey` (`valkey-glide`), `none` (no-op). Keys are namespaced `<prefix>:<cache>:<key>` and `clear()` is namespace-scoped (`SCAN`+`DEL`, never `FLUSHDB`). `cache.type` selects the provider at runtime, the Cargo feature decides what exists, and auto-configuration backs off on an app-registered `dyn CacheManager`. Remote connections are lazy (`warm_up()` is the fail-fast hook) |
| Secrets | `rust_boot_secrets` (ADR-0030, HLD-05, LLD-11) — `SecretManager` + `SecretRef` + existing `SecretString`, backed by `secret-vault = 3.4.0`. Secret values never enter `Config`/Figment: config carries locators (`SecretRef`) only. `SecretVaultManager` initializes lazily and runs behind `dyn SecretManager + Send + Sync`; `SecretVaultLifecycle` warms up and refreshes in `AppContext::start`/`stop`. Base features are env/files sources; `secrets-aws`, `secrets-gcp`, `secrets-azure`, `secrets-vault`, `secrets-memory-encryption` enable providers/AEAD. Auto-configuration backs off on an app-registered manager; tests substitute via `TestApp::replace_dyn` or `InMemorySecretManager` |
| Observability | `observability::init` = `tracing` subscriber (env-filter, JSON option) + OTel provider (`tracing-opentelemetry`; OTLP/HTTP export iff `observability.otlp-endpoint`), canonical `http_request` span-field contract with W3C parent continuation, trace/span ids bridged into `RequestContext` (`with_trace_ids`) — logs, contexts, and outbound calls share one OTel trace (ADR-0006 §5); Prometheus metrics recorder + facade-based `http_requests_total`/duration; redaction rails (`SecretString` serde-blocked at compile time, `[REDACTED]` serializers) |
| Security | Authentication + extraction (ADR-0013, ADR-0020, ADR-0022): `Principal { subject, roles, authorities, claims }` (validated `Role` newtype, `ROLE_`/`SCOPE_` normalized once; optional `Claims` map with configurable log redaction), the `Authenticator` trait, and `JwtAuthenticator` behind `security-jwt` (`jsonwebtoken`, alg allow-list, `none` rejected, `exp`/`nbf`/`iss`/`aud`, exactly one key source: `jwks-url` \| `public-key` PEM \| `secret`; `security-jwt-jwks` adds the `reqwest` fetcher with TTL + single-flight refresh). `security-session` adds browser auth: an opaque `HttpOnly` session cookie (244-bit id, rotated on login), a pluggable `SessionStore` (`register_dyn`; in-memory shipped), `SessionManager`/`SessionAuthenticator`, and the `CsrfGuard` + `require_csrf` double-submit check (constant-time, only for cookie-authenticated unsafe methods). `middleware::require_authenticated` inserts the principal in request extensions; `Principal` and `RequireAnyRole<R>` extractors return 401/403 respectively; `Bearer`/`RequireAuth`/`CurrentUser` remain the extraction-only primitives. `#[pre_authorize("isAuthenticated()" \| "hasAnyRole('acme-user','acme-admin')")]` on a `#[controller]` route is compile-time sugar over the same guard (401 without a principal, 403 without the grant); arbitrary pointcuts/SpEL stay out of scope (HLD-01 N5/N6) |
| Actuator | `rust_boot_actuator::router(ctx)` — mounted by the app (`nest("/actuator", …)`, not auto-registered): `/health` over core's `HEALTH_INDICATORS` slice (liveness/readiness groups, 503-on-Down), `/info` (app-registered `AppInfo`), `/metrics` (Prometheus text, 503 without a recorder), `/env` (key-pattern + URL-userinfo redaction, ADR-0013), `/components` (descriptor slices — never instance downcasting; the Spring `beans` counterpart) |
| Messaging | `rust_boot_messaging` (contract shipped; broker adapters specified in ADR-0031/HLD-06/LLD-12, pending review): `MessageHeaders: ContextCarrier` (canonical-case keys), `MessageEnvelope`, `MessageHandler`, `publish_headers`/`publish_from_current`/`consume_context`, and `LoopbackBus` as the dummy in-process transport. Planned broker adapters are wrapper-only `MessageTransport` implementations over `rdkafka` (Kafka/Confluent), `lapin` (RabbitMQ), `fe2o3-amqp` (AMQP 1.0/ActiveMQ), `pulsar` and `mqi` (IBM MQ), behind Cargo features with capabilities, manual ack, retry/DLQ and explicit provider selection. HLD-04 §7's rule is structural, not policy: no credential argument on publish, the credential header name is stripped whatever `context.propagation.headers` whitelists, and consume extracts through a no-credential carrier view — a message can neither carry nor mint a credential |
| Testing | `rust_boot_test::TestApp` — isolated config (`no_files` + no env/args), `replace`/`replace_dyn` (the `@MockBean` analogue, `mockall` re-exported), `slice_to`/`web_slice`/`web_slice_to(&[name])` (descriptor-graph pruning + matching mount subset); `TestServer` drives the real layered router in-process (`.bearer`/`.cookie`/`.csrf`/`.json`/`.correlation`, `.is_problem`), so no sockets or sleeps |

Only **`rust-boot-data-diesel`** remains a scaffolded stub (deferred
indefinitely per ADR-0017's sequencing note). The rest graduated: `web` in 5;
data guard + `data-seaorm`/`data-sqlx` in 6a; `http-client` in 7; observability
in 8; security bearer primitives in 9 — extraction only, per HLD-01 N5 — then
authentication (`Principal`/`Authenticator`/JWT/JWKS) in 14 under ADR-0020; actuator
in 10; autoconfigure machinery + the `BootHttpClient` default module in 11;
messaging carrier + the `rust-boot-test` harness in 12. Still open in those
areas: `#[transactional]` macro, `#[finders]`/`#[sea_repository]` sugar and the
`@DataJpaTest` in-memory-DB helpers (6b), and a real message broker (v2, ADR-gated).

## Quick start

```sh
cargo test --workspace
cargo run -p hello-world
# override bound config (env nesting uses a double underscore):
RUST_BOOT_APP__GREETING="Hi from the environment" cargo run -p hello-world

# web sample (axum server on 127.0.0.1:3000, Ctrl-C to stop):
cargo run -p web-demo
curl localhost:3000/hello/world
# data layer (SeaORM + in-memory sqlite, transactions via the TxState guard):
curl -X POST localhost:3000/orders -H 'content-type: application/json' -d '{"customer":"ada","qty":2}'
curl localhost:3000/orders
# outbound propagation (the backend sees THIS request's correlation id):
curl -i localhost:3000/propagate
# actuator (explicitly mounted by the demo — note /components, not /beans):
curl localhost:3000/actuator/health
curl localhost:3000/actuator/env | jq '.datasource.url'   # → "postgres://***@db.internal/app"

# configuration lives in examples/web-demo/application.yml — edit it and restart,
# no rebuild. Highest layer wins: file < code < env < CLI:
grep -n 'greeting:' examples/web-demo/application.yml            # "hello from application.yml"
RUST_BOOT_APP__GREETING="Howdy from env" cargo run -p web-demo   # env beats the file
cargo run -p web-demo -- --app.greeting="Howdy from CLI"         # CLI beats env
curl localhost:3000/actuator/env | jq '.app, ."http-client", .data'

# the whole gate CI runs (fmt, clippy -D warnings, tests, the feature matrix,
# the data-starter exclusion negative check, packaging metadata,
# rustdoc -D warnings, MSRV, live smoke):
./ci.sh
./ci.sh --quick      # fmt + clippy + test only
```

The `hello-world` sample registers components, binds `AppConfig`, runs lifecycle
hooks, propagates a `RequestContext` into a child task, and shuts down
gracefully on Ctrl-C (exit 0; a startup failure returns
exit status 1 *after* dropping the runtime, so pending task destructors — e.g. a
transaction guard's `Drop` rollback — still run; see `docs/lld/01` §1.2). `web-demo`
exercises `#[controller]`, concrete and
trait-object `Inject<T>`, validation, `problem+json` errors, and the data layer:
a SeaORM pool registered as a concrete singleton, startup migrations behind
`data.migrate_on_start`, an atomic two-table POST whose rejected path rolls both
inserts back through the guard's `Drop`. It installs the observability
pipeline, so requests log through the canonical `http_request` span
(correlation + OTel trace/span ids) and `/propagate` continues the caller's
W3C trace into the outbound call.

Since increment 13 the demo is also **tested** (`examples/web-demo/tests/app.rs`,
18 cases through the harness), including the claims that were previously only
curl-verifiable: the rejected `POST /orders` rolling *both* inserts back, the
allow-listed bearer reaching the backend, `/actuator/env` leaking neither demo
secret, and the descriptor slices actually being linked.

```rust
// the same shape in your own tests — no socket, no port, no sleep
use rust_boot_test::{TestApp, TestServer};

#[tokio::test]
async fn orders_endpoint_rejects_oversized_qty() {
    let server = TestApp::new()
        .toml("[data]\nmigrate_on_start = true")
        .replace_dyn::<dyn Repo + Send + Sync>(std::sync::Arc::new(MockRepo::new()))
        .serve()
        .unwrap();

    let resp = server
        .post("/orders")
        .json(&serde_json::json!({ "customer": "max", "qty": 500 }))
        .send()
        .await;

    assert_eq!(resp.status_code(), 409);
    assert!(resp.is_problem()); // RFC 7807, like every other error shape
}
```

## Risks & limitations

`rust-boot` is pre-1.0. Read this before adopting it.

### Build & linker

- **`linkme` + LTO/DCE is the #1 production risk.** Component registration uses
  `linkme` linker sections. Aggressive LTO (`lto = "fat"` / `"full"`) can strip
  registered components as "dead code", causing **silent** `ContextError::Missing`
  at startup with no compile error. **Use `lto = "thin"`**:
  ```toml
  [profile.release]
  lto = "thin"   # required — do not use "fat"/"full"
  ```
  Add a CI smoke test that builds and runs the app under `--release`.
- **Platform support is best-effort.** Linker-section registration can behave
  differently on `wasm32-unknown-unknown`, Windows DLL boundaries, and some BSD
  toolchains. Native Linux/macOS/Windows are the primary target.
- **Doctests do not gather components.** Each doctest is a separate binary, so
  `#[component]`s defined in doctests are not registered.

### Dependency injection

- **TypeId-only (v0.1).** Components are identified by `std::any::TypeId`.
  Same-named structs in different modules coexist automatically. For **multiple
  singletons of the same concrete type** there is still no string qualifier:
  depend on a trait (below) or wrap the type in a newtype.
- **Trait-object seam (ADR-0019).** Depend on `Arc<dyn Trait + Send + Sync>` and
  register the concrete/mock implementation at builder time:
  `ContextBuilder::register_dyn::<dyn Trait + Send + Sync>(Arc::new(MockRepo))`,
  read back with `AppContext::get_dyn`. This enables `mockall`-style mocking and
  interface-based decoupling. `#[component]` itself still targets inherent `impl`
  blocks — there is no trait-impl registration.
- **Runtime-built singletons (6a).** Objects that can only exist at runtime — a
  database connection pool is the canonical case — enter the graph as concrete
  pre-built leaves: `ContextBuilder::register::<Pool>(Arc::new(pool))`, read
  back via `Inject<Pool>` / `AppContext::get`. Still builder-time only; the
  store remains write-once (ADR-0008).
- **Cross-crate graph errors are startup errors, not compile errors.** `linkme`
  assembles descriptors at link time, so missing/cycle/duplicate detection runs in
  `AppContext::build` (ADR-0014). Intra-crate, `rustc` still type-checks
  constructors.

### Configuration

- **`#[config]` requires you to derive `serde::Deserialize`.**
- **Relaxed binding is a subset.** snake_case is canonical and kebab-case is
  aliased; camelCase keys are not unified (v0.1).
- **Do not log `Config` wholesale.** `Config` derives `Debug` over `Figment` and
  may include secrets. The actuator `/env` endpoint redacts secret-shaped keys
  automatically.

### Transactions

- **Explicit guard is the supported API (shipped in 6a).** The `TxState<D>`
  guard owns the native transaction; `executor()` threads `&mut` into
  participating calls; dropping an uncommitted guard rolls back through the
  native transaction's own `Drop` (verified on real sqlite in the data-starter
  tests). The `#[transactional]` body-rewriting macro is experimental and
  feature-gated (**6b**); do not build on it yet.
- **In-memory sqlite is a single connection.** SeaORM/sqlx sqlite pools
  (`sqlite::memory:`) hold one connection; work done inside an open
  transaction must go through the guard's executor, not the pool — the pool
  is waiting on it.

### Outbound HTTP (`BootHttpClient`)

- **Fluency is the safety:** `client.get(url).send()` is the propagation
  pipeline. Dropping to reqwest via `into_builder()` and calling *its*
  `send()` skips propagation entirely — pinned by test, but read it before
  using the escape hatch.
- **Retries are opt-in and narrow** (default off): transport errors only
  (connect/timeout), idempotent methods only, and only when the request can
  be re-cloned (streaming bodies are never re-sent). HTTP-status retries
  don't exist — 4xx/5xx are `Ok` responses by design.
- **Credentials:** the bearer leaves this process only when
  `authorization.enabled` **and** the exact target host is allow-listed (or
  a `TokenExchanger` scopes it). Prefix/suffix host matching is not
  implemented — exact equality only, deliberately.
- **Cookies are structurally never propagated** — reqwest's `cookies`
  feature is not compiled into the client's dependency graph.

### Observability

- **Subscriber and metrics recorder are install-once globals.**
  `observability::init` returns `AlreadyInstalled` on a second call — embed
  it once at the process entry point (the demos do it first thing in `main`).
- **Trace ids come from the active OTel span, always.** Without
  `init`, `RequestContext` keeps header-extracted ids (graceful degradation);
  with `init`, ids logged, exported, and injected downstream are one trace.
  `observability.otlp-endpoint` unset = local-only ids, nothing leaves.
- **Secrets:** `SecretString` cannot serialize in plaintext (compile-time),
  `Debug` is redacted, and `SecurityContext` deliberately derives neither
  `Clone` nor `PartialEq`.

### Housekeeping

- **MSRV is pinned at 1.99.** `rust-version` lives in `[workspace.package]` and
  every crate inherits it. The number is *derived*: `secret-vault 3.4.0` (the
  `rust-boot-secrets` backend, ADR-0030) declares `rust-version = "1.99"`,
  which is higher than the 1.94 floor of `sqlx 0.9.1`/`sea-orm 2.0.4`. It is
  checked by `ci.sh` and the CI `msrv` job, both of which read the version from
  `Cargo.toml` so the pin and the job cannot disagree.
- **CI is `./ci.sh`.** `.github/workflows/ci.yml` calls the same script, so local
  and CI cannot drift. One finding it caught that `cargo test --workspace` had
  been hiding: **`rust-boot-data-diesel` did not compile standalone** —
  `diesel-async 0.5.2` used `futures_util::try_join!` without enabling the feature
  that provides it, and workspace feature unification masked the break.
  `diesel-async 0.10` enables the futures-util features it needs itself, so the
  explicit workaround is gone; the matrix still checks every member in isolation,
  which is what a user's `cargo add` actually resolves.
- **Licensing is real now.** The workspace declared `MIT OR Apache-2.0` while
  shipping no license text; `LICENSE-MIT` and `LICENSE-APACHE` are present, the
  latter fetched verbatim from apache.org and checksum-verified — license text is
  not something to retype from memory.
- **`data-diesel` is still a stub.** Messaging ships its *contract* (carrier,
  envelope, handler, loopback dummy) but **no broker** yet — broker adapters are
  specified in ADR-0031/HLD-06/LLD-12 and pending review. `web` (5), the data
  layer (6a), `http-client` (7),
  `observability` (8), `security` (9), `actuator` (10), `autoconfigure` (11) and
  `test` (12) ship.
- **Secret discipline is redaction, not non-clonability.** `secrecy`'s
  `SecretString` *does* implement `Clone` (contrary to an early ADR-0013
  note) — a copied secret is still redacted in `Debug`/logs and never
  serializes, so the leak surface is what matters, not the copy. `Bearer`
  and `SecurityContext` choose `!Clone`/`!PartialEq` as extra discipline,
  but do not rely on it as the sole guard. With `rust-boot-secrets`,
  secret material stays outside `Config`/Figment and is accessed only through
  `SecretManager`; config holds `SecretRef` locators, which are safe to log
  and appear in `/actuator/env` only as references.

## Project phases

| Phase | Goal | Location |
|---|---|---|
| 1. Analysis | Inventory Spring Boot's building blocks, runtime mechanisms, and what has no direct Rust equivalent | [`docs/analysis/`](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/analysis) |
| 2. HLD | High-level design: crate layout, core abstractions, module boundaries | [`docs/hld/`](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/hld) |
| 3. LLD | Low-level design: per-crate types, traits, and mapping tables | [`docs/lld/`](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/lld) |
| 4. Decisions | Architecture Decision Records | [`docs/decisions/`](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions) |
| 5. Implementation | Cargo workspace, crates, sample apps, CI gates | `rust-boot-*`, `examples/{hello-world,web-demo,sample-rust-boot}/`, [`ci.sh`](https://github.com/rust-boot/rust-boot-framework/blob/main/ci.sh) |

## Workflow

1. Analysis docs are produced first — they are the source of truth for what
   rust-boot must support (and consciously *not* support).
2. HLD is derived from the analysis.
3. LLD is derived from the HLD, one doc per core crate.
4. Every significant design choice gets an ADR in `docs/decisions/`.
5. Increments are implemented against the LLDs, each with tests, a sample
   update, and a progress-plan update.

## License

Dual-licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
  or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option. SPDX identifier: `MIT OR Apache-2.0`, declared in
`[workspace.package]` and inherited by every crate in the workspace.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in rust-boot by you, as defined in the Apache-2.0 license, shall
be dual licensed as above, without any additional terms or conditions.
