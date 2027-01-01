# rust-boot — Progress & Plan

> **Last updated:** 2027-01-01
> **Repo:** `/Users/saurabhsuman/Documents/Idea/code/rust-boot`
> **State:** Increments 1–12 green and committed. 6a: data boundary +
> `TxState` guard + SeaORM/sqlx; 7: `BootHttpClient`; 8: observability
> (subscriber/OTel/metrics, span contract, trace-id bridge); 9: security
> bearer primitives (`Bearer`/`RequireAuth`/`CurrentUser`, thin per
> HLD-01 N5); 10: actuator (`/health[?group=]`, `/info`, `/metrics`,
> `/env` redacted incl. URL-userinfo, **`/components`** — the `beans`
> rename, mounted via explicit `nest`); 11: autoconfigure — core module
> machinery (TypeId-keyed conditions, `(order,name)` evaluation in
> `build()` ahead of the same validation — no second container),
> `BootHttpClient` default module, verified `compile_error!` data mutual
> exclusion, `ContextConfig` → web propagator wiring, web-demo fully
> auto-configured (link finding: cross-rlib linkme entries need a
> binary-side `#[used]` anchor, LLD-02 §2.4); 12: messaging + test
> harness — `MessageHeaders: ContextCarrier` with no bearer on an event in
> either direction regardless of config (no credential argument out, the
> credential name stripped even if `context.propagation.headers` whitelists it,
> no-credential carrier view in) + `LoopbackBus` dummy (still no broker:
> that stays ADR-gated); `ContextBuilder::exclude/replace/replace_dyn` +
> `ConfigBuilder::no_files()`; `rust-boot-test` = `TestApp` (isolated
> config, `@MockBean` overrides, controller-seeded graph pruning via
> `Injection::type_id` + web subset mounting) and `TestServer` in-process
> HTTP; actuator tests now run on the harness (two were silently reading
> the developer's config); **13: release polish** — `ProblemLayer` so
> *every* error shape (axum's own rejections, 405) is `application/problem+json`,
> `web-demo` as a library with 18 harness tests (new linker obligation: rlib
> descriptors need `pin_registrations()`, LLD-02 §2.4), `ci.sh` (12 gates) +
> Actions calling it, LICENSE files + publishable metadata, **MSRV 1.89 derived
> and compile-verified**, ADR index + divergence log (ADR-0018's macro is
> accepted-but-unbuilt). CI immediately caught that `rust-boot-data-diesel`
> never compiled standalone (upstream `diesel-async` feature gap, now fixed).
> **Post-13 (2026-12-12):** `#[rust_boot_framework::main]` no longer calls `process::exit` —
> it returns `std::process::ExitCode` and drops the runtime first, so pending task
> destructors run (ADR-0015 puts a transaction guard's rollback in `Drop`); the same
> fix applied to `web-demo`, where the observability guard's force-flush was being
> skipped on the failure path. Locked by `rust-boot-macros/tests/main_exit.rs`
> (progress-plan §6 constraint #10). Next: 6b (`#[transactional]`, finders, Diesel, `@DataJpaTest` helpers) or the
> remaining 13 stragglers (`#[main]` registrations, panic safety net, guides).
> **Authentication (2026-12-13, ADR-0020):** `rust-boot-security` gained a
> `Principal`/`Role` model, the `Authenticator` seam, `JwtAuthenticator`
> (`jwt` feature; `jwks-url` under `jwt-jwks`), `require_authenticated`
> middleware, and `Principal`/`RequireAnyRole` extractors (401 vs 403). N5 is
> narrowed, not removed: pointcut method security stays out. This is the
> increment that makes `@PreAuthorize("hasAnyRole(...)")` expressible as a typed
> Rust guard instead of a doc-level "out of scope".
> **Claims amendment (2026-12-21):** `Principal` now carries an optional verified
> `Claims` map (`None` for session/opaque tokens), `sub` is mirrored into the map,
> and claim logging is redacted by default with `loggable-claims`/`sensitive-claims`.
> `KeycloakAuthenticator` and `/api/me` read verified claims instead of re-decoding
> the token; `serde_json` is now a mandatory dependency of `rust-boot-security`.
> `cargo test --workspace` passes (262 tests at the time; 412 as of 2026-12-23)
> and `./ci.sh --live` is green;
> `hello-world` and `web-demo` both run end-to-end.
> **Security enhancement, issue #7 (2026-12-22):** browser sessions + CSRF
> shipped (ADR-0022, feature `security-session`), followed by web hardening
> (security headers + declarative CORS, ADR-0023) and structured security
> audit events (ADR-0024). Phase 1 of the issue is complete; the phased
> ledger and the logical ADR map for Phase 2+ live in
> `docs/plans/security-enhancement-issue-7.md`.
> **Request deadlines & named HTTP clients (2026-12-23, ADR-0025/0026/0027,
> shipped):** an opt-in inbound deadline
> (`server.request-timeout-ms` → 504 `problem+json`, cancelling the handler and
> its downstream calls), the full config-exposed reqwest transport attribute
> set, and per-downstream clients (`http-client.clients.<name>.*`: base URL,
> transport settings, TLS material by file path) reachable through an
> `HttpClients` registry that hands out ready-to-call handles.
> **Secret management (2026-12-25, ADR-0030, shipped):** `rust-boot-secrets`
> integrates `secret-vault 3.4.0` as an infrastructure component of configuration
> management. `SecretManager` + `SecretRef` + the existing `SecretString`; secret
> values never enter `Config`/Figment, and `rust-boot-core` never depends on
> `secret-vault`. Auto-configuration registers `dyn SecretManager + Send + Sync`
> and backs off on an app manager; `SecretVaultLifecycle` warms up and refreshes in
> `AppContext::start`/`stop`. Base providers are env/files; AWS/GCP/Azure/Vault
> and AEAD memory encryption are opt-in Cargo features. Workspace MSRV is now
> **1.99** (the `secret-vault 3.4.0` floor).
> **Messaging broker adapters (2026-12-25, ADR-0031, implemented behind features):**
> `docs/decisions/0031-messaging-broker-adapters.md`,
> `docs/hld/06-messaging.md` and
> `docs/lld/12-rust-boot-messaging.md` specify wrapper-only adapters over
> `rdkafka`, `lapin`, `fe2o3-amqp`, `pulsar` and `mqi` behind Cargo features:
> `MessageTransport` SPI with capabilities, automatic/manual acknowledgement,
> shared retry/DLQ, explicit `transport_from_config`, no `-core`/per-provider
> crates and no auto-registration in v1. Shared contract and adapters are
> implemented in `rust-boot-messaging` (`--all-features` compiles; 72 unit tests
> pass). Full implementation plan: `rust-boot-messaging-implementation-plan.md`.

This document is the working plan. It records what exists, what is half-finished, and the
ordered path forward. Design sources of truth remain `docs/hld/`, `docs/lld/`, and
`docs/decisions/`.

---

## 1. Objective & ground rules

Build **rust-boot**: a Spring Boot-inspired framework for Rust (not a port of an app).

Non-negotiable architecture decisions already made:

| Area | Decision |
|---|---|
| Auto-configuration | Compile-time: Cargo features + `#[cfg]`; thin runtime registry only for app wiring (ADR-0001) |
| DI | Compile-time registry via `linkme` (ADR-0003/0007); TypeId-only resolution (Option 3) — one singleton per concrete type; builder-time seams: trait objects `register_dyn`/`get_dyn` (ADR-0019) + concrete pre-built leaves `register` (runtime pools etc., 6a) |
| Web substrate | `axum` + `tower` + `tokio` only; no multi-framework abstraction (ADR-0005) |
| Data | SeaORM default, pluggable boundary; sqlx + diesel starters also ship in v1 (ADR-0004/0017) — 6a ships SeaORM + sqlx, **Diesel re-sequenced** (scope call 2026-11-25, ADR-0017 sequencing note) |
| Transactions | Explicit guard in v1; `#[transactional]` macro experimental, feature-gated (ADR-0002/0018) — guard shipped in 6a, macro deferred to 6b |
| Context | `RequestContext`/`ContextCarrier` in core, **HTTP-free** (ADR-0006/0016) |
| Child tasks | `BootTask::spawn` is the only sanctioned propagation primitive (ADR-0009) |
| Secrets | `secrecy::SecretString`, no log/serialize leaks (ADR-0013); external secrets via `rust-boot-secrets` over `secret-vault` (`SecretManager`/`SecretRef`), never merged into `Config` (ADR-0030) |
| Validation | Compile-time best effort **plus mandatory startup backstop** (ADR-0014) |

**Definition of done per increment:** code + unit/integration tests + example
update + docs sync + `./ci.sh` green (since increment 13 that replaced bare
`cargo test --workspace` as the gate: it adds clippy `-D warnings`, the feature
matrix with each crate checked standalone, the exclusion negative check, packaging
metadata, rustdoc, and MSRV) + commit.

---

## 2. Repository snapshot

- Cargo workspace with **20 members** (16 crates + 4 examples: `hello-world`,
  `web-demo`, `sample-rust-boot`, `session-demo`), centralized
  `[workspace.dependencies]` in the root `Cargo.toml`.
- Docs complete: 4 analysis docs, 6 HLD docs (`01`–`04` plus `05-secret-management`
  and `06-messaging`), **31 ADRs** (all accepted, indexed with a divergence log in
  `docs/decisions/README.md`), 12 LLD docs + index (all reconciled; `12` specifies the
  feature-gated messaging adapters), per-increment plans in `docs/plans/`.
- **Build/release infrastructure** (increment 13, extended): `ci.sh` — the single
  definition of green (12 gates: fmt, clippy `-D warnings`, tests, 40-combination
  feature matrix with every crate checked standalone, the data-starter exclusion
  negative check, `cargo package` metadata lint, license presence, rustdoc
  `-D warnings`, MSRV, optional live smoke) — plus `.github/workflows/ci.yml`
  calling it and an MSRV job that reads `rust-version` from `Cargo.toml`.
  `LICENSE-MIT` / `LICENSE-APACHE` present (Apache text checksum-verified against
  apache.org); `[workspace.package]` carries `rust-version = "1.99"` (required by
  `secret-vault 3.4.0`, ADR-0030), authors/repository/homepage/documentation,
  inherited by all 16 crates; `publish = false` on the examples and the
  `data-diesel` stub.
- Real code lives in `rust-boot-core`, `rust-boot-macros`, `rust-boot-web`,
  `rust-boot-autoconfigure`, `rust-boot-data` + `data-seaorm`/`data-sqlx`,
  `rust-boot-http-client`, `rust-boot-observability`, `rust-boot-security`,
  `rust-boot-actuator`, `rust-boot-messaging` (contract + dummy transport;
  broker-adapter design in ADR-0031, not yet implemented),
  `rust-boot-cache` (cache abstraction + providers), `rust-boot-secrets`
  (`SecretManager` over `secret-vault`), `rust-boot-test` (slice/mock harness), the
  `rust-boot-framework` umbrella, and
  `examples/{hello-world,web-demo,sample-rust-boot,session-demo}`.
  **`rust-boot-data-diesel` is the only remaining stub** (deferred indefinitely
  per ADR-0017's sequencing note).

### Commit history

| Commit | Contents | Status |
|---|---|---|
| `470a308` | Workspace scaffold, all docs, crate stubs | ✅ green |
| `1b874d2` | Increment 1 — compile-time component registry + startup validation | ✅ green |
| `f7a48d4` | Increment 2 — lifecycle, graceful shutdown, `#[rust_boot_framework::main]` | ✅ green |
| `b354313` | Increment 3 — request context, task-local propagation, `BootTask` | ✅ green |
| `efe4373` | Increment 4 — figment config binding + `#[config]` macro | ✅ green |
| `52e82d5` | TypeId-first DI (Option 3), qualifier overrides, linkme path redirection | ✅ green |
| `cb0bfa7` | TypeId-only DI — qualifier/`name` key removed, docs retrofitted | ✅ green |
| `7586425` | ADR-0019 draft — trait-object DI seam | ✅ green |
| `67b20b0` | ADR-0019 implemented — `register_dyn`/`get_dyn` + `dyn_map` | ✅ green |
| `0f0e441` | Priority-0 cleanups — `tracing` logging + boxed `figment::Error` | ✅ green |
| `31bd6f2` | `LifecycleUpcast` alias (clears `type_complexity`) | ✅ green |
| `10a807d` | Increment 5 steps 0–1 — LLD-03/ADR-0011 reconcile + web-demo scaffold | ✅ green |
| `267a0df`…`39d3c04` | Increment 5 steps 2–8 — full minimal web substrate | ✅ green |

Test count by milestone: 39 (`efe4373`) → 40 (`cb0bfa7`) → 44 (`67b20b0`,
TypeId-only + ADR-0019 seam) → **66** (Increment 5 complete). `hello-world` and
`web-demo` both run end-to-end.

### Working tree

Clean. Increment 5 (minimal web substrate) is complete and committed
(`10a807d`…`39d3c04`): `#[controller]`, `Inject<T>` (concrete + `dyn Trait`),
correlation-only `ContextLayer`, RFC 7807 errors, `Validated<T>`, startup DI
validation, `web-demo`.
Increment 6a (data guard + SeaORM + sqlx) is complete and committed
(`c828bda`…`90fa295` + docs sync): `DataAccess`, `TxState`, `SeaOrm`/`Sqlx`
markers, `CrudRepo`/`SeaCrudRepo`, `Migrator`/`SeaMigrator`,
`ContextBuilder::register`, web-demo persistence.
Next increments: 6b (`#[transactional]` + finder/`#[sea_repository]` sugar;
Diesel starter when picked up), then 7 (http client).

Increment 7 (HTTP client) is complete and committed
(`2cfe383`…`b6fdb56` + docs sync): `BootHttpClient` + fluent `Outbound`,
outbound `HeaderMapCarrier` (ADR-0016 amended), credential gating +
`TokenExchanger` (fail-closed), opt-in idempotent retries, web-demo
`/propagate` live-verified correlation continuity.

Increment 8 (observability) is complete and committed
(`a37f1df`…`985ef69` + docs sync): `rust-boot-observability` init/pipeline,
`request_span` + W3C continuation + trace-id bridge (`with_trace_ids`),
web `otel` feature + metrics, redaction rails, web-demo live-verified.
Increment 9 (security primitives) is complete and committed
(`cc8faa8`…`4000406` + docs sync): `rust-boot-security` `Bearer`/
`RequireAuth`/`CurrentUser` (thin by HLD-01 N5 — extraction, not
validation), web-demo guarded routes, ADR-0013 `!Clone`-premise finding
recorded. Increment 11 (autoconfigure) is complete and committed
(`1f6348b`…`bb083a1` + docs sync): module machinery + `BootHttpClient`
default + mutual exclusion + config-driven propagator, web-demo
auto-configured live.
Increment 12 (messaging carrier + test harness) is complete and committed
(`ec2fbe5`…`65a1e60` + docs sync): graph exclusion/override primitives, `no_files`,
`MessageHeaders`/`LoopbackBus` with the credential rule closed both ways, and
`TestApp`/`TestServer` (actuator now runs on it). Next: increment 13 or 6b.

---

## 3. Completed work (detail)

### Phase 0 — Design documentation ✅

- `docs/analysis/` — 4 docs (Spring Boot inventory, runtime mechanisms, Rust gaps, options).
- `docs/hld/` — `01-architecture-overview`, `02-core-abstractions`,
  `03-web-data-cross-cutting`, `04-context-propagation`.
- `docs/decisions/` — ADR-0001 … ADR-0018 + index.
- `docs/lld/` — `01-core`, `02-autoconfigure`, `03-web`, `04-data`, `05-actuator`,
  `06-mapping-table`, `07-http-client`, `08-observability` + index.

### Increment 1 — Component registry ✅ (`1b874d2`)

- `ComponentDescriptor` (const-constructible: name, deps, `make` fn, lifecycle upcast).
- `linkme` distributed slice `COMPONENTS` + `component_descriptors()` (name-sorted).
- `Store`: `TypeId` → `Arc<dyn Any + Send + Sync>`, write-once, internal-only
  (originally `(TypeId, name)`; qualifier removed in §4.4)
  (ADR-0008). Key uses the **concrete inner type id** (regression-tested).
- `AppContext::build()`: duplicate / missing / cycle validation over the whole slice,
  deterministic name-sorted DFS, topological construction (ADR-0014).
- `ContextError` with named diagnostics (`Duplicate`, `Missing`, `Cycle`, `Construct`).
- `#[component]` macro (inherent impl, `pub fn new`, `Arc<T>` params).
- Tests: happy path, duplicate, missing dep, cycle, self-cycle.

### Increment 2 — Lifecycle & bootstrap ✅ (`f7a48d4`)

- `Lifecycle` trait (`start`/`stop`, `async_trait` re-export).
- `#[component(lifecycle)]` emits a compile-checked `Arc<dyn Lifecycle>` upcast.
- `AppContext::start` (forward, rollback already-started on failure) /
  `stop` (reverse order, continues past failures, returns first error).
- `run(body)` bootstrap: build → start → body vs `ctrl_c` → stop.
- `#[rust_boot_framework::main]`: builds the multi-thread runtime, injects `ctx`, maps errors to
  stderr + `exit(1)`.
- `examples/hello-world` demonstrates lifecycle + graceful shutdown.

### Increment 3 — Request context & propagation ✅ (`b354313`)

- `context::request_context`:
  - `ContextId` (UUIDv4), `ContextMetadata` (correlation/trace/span),
    `ContextAttributes`, `SecurityContext` (`secrecy`, redacted `Debug`, zeroized,
    **not `Clone`**), `RequestContext` + builder.
  - Correlation id sanitizer (strip CRLF/injection chars, cap length).
- `context::task_local`: `CURRENT_CONTEXT`, `current_context()` (never panics),
  `with_context()` scope; `RequestContext::current()` convenience.
- `task::BootTask`: `spawn`/`captured` capture context **and** tracing span; raw
  `tokio::spawn` deliberately does not propagate (pinned by test).
- `context::propagation` (protocol-independent, ADR-0016):
  - `ContextCarrier`, `ContextPropagator`.
  - `CorrelationSource` (`correlation-id` | `request-id` | `trace-id`), policies with
    ADR-0012 defaults (trace + correlation on, headers empty, auth off + host allow-list).
  - `DefaultPropagator`: inject/extract, W3C `traceparent` parse/emit with validation,
    credential injection only through the explicit host-gated path.
- Tests cover redaction, sanitization, traceparent validation, source selection,
  auth non-injection, BootTask chaining.

---

## 4. Increment 4 — Config binding ✅ (`efe4373`)

**Goal:** figment-based merged configuration + typed `#[config]` structs injected as
`Arc<T>` components (HLD-02 §3, LLD-02 §3, LLD-01 §5).

### 4.1 Implemented

`rust-boot-core/src/config.rs` (new, ~500 lines incl. tests):

- `ConfigError` (figment-backed).
- `ConfigComponentDescriptor { name, prefix, make }` +
  `CONFIG_COMPONENTS` linkme slice + `config_component_descriptors()` (sorted).
- `Config` snapshot: `load()`, `builder()`, `get::<V>(key)`, `extract::<T>()`,
  `extract_prefix::<T>(prefix)`, `figment()`.
- `ConfigBuilder`: `dir`, `env_prefix`, `no_process_env`, `no_process_args`, `env_pair`,
  `arg`/`args`, `profile`, `merge`, `toml_str`, `yaml_str`, `build`.
- Merge order (low → high): `application.{toml,yml}` → `application-{profile}.{toml,yml}`
  → programmatic extras → env (`PREFIX_…__…`, lowercased) → CLI (`--key=value`).
- Custom `VarSource` provider (prefix strip, `__`/`.` nesting, lowercase) and
  `insert_path`; CLI parser ignores non `--k=v` tokens.
- 7 unit tests: precedence, env nesting, prefix extraction + serde defaults,
  YAML/TOML merge, CLI filtering, profile overlay, optional files.

Registry integration (modified `registry.rs`):

- `AppContext` now owns `config: Config`.
- `ContextBuilder { config: Option<Config> }` with `.config(...)`; `AppContext::builder()`.
- `AppContext::build()` delegates to the builder (loads process config by default).
- `assemble(config)`:
  1. build config components first (duplicates checked), insert into store;
  2. validate regular components, treating config names as known leaves;
  3. topological construction; config structs are injectable as `Arc<T>`.
- `topo_order` takes `config_names` and treats them as pre-built leaves.

Also modified:

- `error.rs`: `ContextError::Config { reason }` + `ContextError::config(...)`.
- `lib.rs`: `pub mod config;`, config re-exports, `pub use rust_boot_macros::config;`.
- `rust-boot-macros/src/lib.rs`: `#[config]` implemented (struct passthrough, kebab
  aliases, linkme descriptor, `extract_prefix` make fn); `serde` added as a dev-dependency
  for the integration tests.

### 4.2 Finish it — ordered checklist

> **Progress log:** ✅ figment `Format` import fixed. ✅ `VarSource` now parses env/CLI
> values into typed figment `Value`s (mirrors `Env`), so `"7"` binds to `u32`; all 7
> config unit tests pass (core: 23 tests green). ✅ `#[config]` macro implemented
> (prefix/name options, kebab aliases, linkme descriptor, `extract_prefix` binding).
> ✅ 7 new integration tests pass (5 binding + 1 duplicate-name + 1 config/component
> clash, split across separate test crates because each test binary owns its `linkme`
> slice). Macro suite: 16 tests green.

- [x] **Fix figment import** in `rust-boot-core/src/config.rs`:
      `use figment::providers::{Format, Toml, Yaml};`
      (`Format` is the trait that provides `Toml::file`, `Yaml::string`, …).
- [x] **Implement `#[config]`** in `rust-boot-macros/src/lib.rs`, mirroring `#[component]`:
  - grammar: `#[config]`, `#[config(prefix = "db")]`; v0.1 rejects unknown keys.
  - input must be a struct with **named fields**, no generics; error with a clear span
    otherwise.
  - keep the struct unchanged; require the user to derive `serde::Deserialize`
    (document this; do not silently add derives).
  - relaxed binding (v0.1): add a `#[serde(alias = "<kebab-case>")]` to each field that
    does not already have that alias, preserving existing attributes. Canonical keys stay
    snake_case; kebab-case files also bind. (Camel-case unification stays deferred.)
  - emit a `ConfigComponentDescriptor` static into
    `::rust_boot_core::CONFIG_COMPONENTS` (via `::rust_boot_core::__private::linkme`,
    same pattern as `#[component]`), with:
    - `name` = struct ident (allow `name = "..."` later if needed),
    - `prefix` = attribute value or `""`,
    - `make`: `fn(&Config) -> Result<Arc<dyn Any + Send + Sync>, ConfigError>` calling
      `config.extract_prefix::<T>(prefix)` and wrapping in `Arc`.
  - add `#[allow(non_upper_case_globals)]` on the generated static.
  - document the **macro path contract**: using crate needs direct deps on
    `rust-boot-core` **and** `linkme` (same as `#[component]`, ADR-0007).
- [x] **Run the 7 config unit tests** and fix any figment API surprises
      (especially `extract_prefix` on an absent prefix — expected to yield serde defaults).
      → found one real issue: custom `VarSource` emitted `Value::String`, so typed
      numbers failed; now parses values like `Env`.
- [x] **Macro integration tests** — `rust-boot-macros/tests/`:
  - `config.rs`: bind + inject into a `#[component]` (Arc identity), kebab alias,
    serde defaults, independent prefixes + `name` override, invalid value →
    `ContextError::Config` naming the struct/key;
  - `config_duplicate.rs`: duplicate config names → `ContextError::Duplicate`;
  - `config_component_clash.rs`: config name colliding with a component → duplicate.
  - Each test binary has its own `linkme` slice, hence the split (intentional
    duplicates would otherwise break unrelated tests).
  - All use `Config::builder().no_process_env().no_process_args()` for determinism.
- [x] **Facade** (`rust-boot-framework/src/lib.rs`): re-exports the config layer, the full context
      layer, `SecretString`/`ExposeSecret`, `async_trait`, `run_with`, and a `prelude`
      module (`component`, `config`, `main`, `AppContext`, `BootTask`, `RequestContext`, …).
- [x] **hello-world demo**: `#[config(prefix = "app")] AppConfig` injected into
      `Greeter`; prints the bound value and documents
      `RUST_BOOT_APP__GREETING=...`. Verified with the env override (see below).
- [x] **Optional small API**: `run_with(builder, body)` added; `run` delegates to it.
      `#[main(config = ...)]` still deferred.
- [x] **Docs sync**:
  - `app.rs` doc updated (config binding is no longer “later”).
  - LLD-01 §5 now documents the implemented `ConfigComponentDescriptor`, `make(&Config)`,
    alias rule, build order, and duplicate rules.
  - LLD-02 §3.3/3.4 marked with the implemented v0.1 subset.
  - Root `README.md` updated: status, implemented table, quick start.
- [x] **Verify**:
      `cargo check --workspace` clean; `cargo test --workspace` green (39 tests);
      `RUST_BOOT_APP__GREETING=… cargo run -p hello-world` printed the env value and
      exited 0 on Ctrl-C.
- [x] **Commit**: `efe4373` — `feat(core): figment config binding + #[config] macro`.

### 4.3 Risks / decisions (post-implementation)

| Risk | Status / mitigation |
|---|---|
| `Config::load()` reads process env/args inside tests | New tests use `no_process_env()`/`no_process_args()`; component-only test crates are unaffected because they register no config structs |
| `Config` derives `Debug` over `Figment` and may print secrets (DB passwords) | **Open** — do not log `Config` wholesale; add a redacting `Debug`/`debug_summary()` before actuator `/env` (increment 10) |
| `extract_prefix` on a missing prefix | **Resolved** — yields serde defaults (tested) |
| `AppContext::config()` returns `&Config` vs. LLD’s `config::<T>()` sketch | **Resolved** — keep `&Config` (actuator needs it); typed access via `extract`/`extract_prefix`; LLD text aligned |
| `#[config]` requires a `serde::Deserialize` derive | **Documented** in the macro and README; a later `config(derive)` flag can add it |
| Custom `VarSource` emitted strings, breaking typed extraction | **Resolved** — values now parse like `figment::providers::Env` (`"7"` → number, `"true"` → bool) |

### 4.4 Architectural Refinement — TypeId-Only DI & Linkme Isolation ✅

- **Linkme Macro Path Redirection:** Added `#[linkme(crate = ::rust_boot_core::__private::linkme)]` in `rust-boot-macros` so user crates no longer require a direct dependency on `linkme` in their `Cargo.toml`.
- **Option 3 (`TypeId`-Only DI):**
  - Added `Dependency { type_id: fn() -> TypeId, type_name: fn() -> &'static str }` to `rust-boot-core::registry`.
  - Added `type_id: fn() -> TypeId` to `ComponentDescriptor` and `ConfigComponentDescriptor`.
  - `Store` is keyed by `TypeId`; `Store::get::<T>()` / `AppContext::get::<T>()` are the single lookup API.
  - Graph assembly (`AppContext::assemble`) resolves edges by `TypeId`; structs sharing an identifier in different modules (e.g. `billing::OrderService` vs `shipping::OrderService`) do not collide.
  - Fully-qualified `type_name` via `concat!(module_path!(), "::", stringify!(...))` emitted for actuator beans and diagnostic uniqueness.
  - Qualifier attributes (`#[component(name)]`, `#[inject(name)]`) were removed; multiple instances of the same concrete type are not representable.
  - Tests: `duplicate.rs` (coexistence of same struct name across modules), `duplicate_component.rs` (same type registered twice), `config_duplicate.rs` (same config TypeId twice), `config_component_clash.rs` (config/component TypeId clash).
  - All 40 workspace tests pass.

### 4.5 Architectural Refinement — Trait-Object DI Seam (ADR-0019) ✅

- **`Store` two disjoint maps:** `map` (concrete, `Arc<dyn Any…>`) + `dyn_map`
  (`Box<dyn Any + Send + Sync>` wrapping `Arc<dyn Trait + Send + Sync>`). Erasing
  the **container** (not the trait object) is what makes it compile — `Arc<dyn Trait>`
  cannot upcast-coerce to `Arc<dyn Any>` (ADR-0003 §3 opt-in dynamic dispatch).
- **`Store::get_dyn<T: 'static + Send + Sync + ?Sized>()`** looks up by
  `TypeId::of::<T>()` and downcasts the box back to `Arc<T>`.
- **`ContextBuilder::register_dyn::<dyn Trait + Send + Sync>(arc)`** records a
  builder-time trait object; **`AppContext::get_dyn`** exposes the lookup.
- **`AppContext::assemble(config, dyn_regs)`** inserts trait objects as pre-built
  leaves (config → dyn → components). A trait object collides only with itself or a
  same-`TypeId` leaf — never with a concrete impl (`TypeId::of::<Concrete>() !=
  TypeId::of::<dyn Trait + Send + Sync>()`). Missing → `ContextError::Missing`;
  duplicate → `ContextError::Duplicate`.
- **Macro:** `expand_component` detects `Type::TraitObject` deps and emits
  `Store::get_dyn` (concrete deps keep `Store::get`); `Dependency` is unchanged
  (graph edges stay `TypeId`-based).
- **Tests:** `registry.rs::store_roundtrips_trait_objects` (core) and
  `tests/dyn_seam.rs` (mock substituted, missing → `Missing`, duplicate →
  `Duplicate`).
- **Not covered (follow-ups):** trait-object `Lifecycle` hooks; `Inject<dyn Trait>`
  in web (ADR-0011); slice/subgraph isolation (`rust-boot-test`, increment 12).
- All **44** workspace tests pass.

---

## 5. Pending roadmap (after increment 4)

Order is dependency-driven; each item is one increment with its own tests/example/docs/commit.

### Increment 5 — Web layer (LLD-03, ADR-0011) ✅

Minimal web substrate delivered (steps 0–8, commits `10a807d`…`39d3c04`):

- [x] `#[controller]` → axum `Router` registration (`#[get]`/`#[post]`/`#[put]`/
      `#[patch]`/`#[delete]`), folded via `assemble_router` (name-sorted merge).
- [x] `Inject<T>` extractor (single-wrap `FromRequestParts`) hydrated from `AppContext`.
- [x] `Inject<dyn Trait + Send + Sync>` — one `?Sized` impl serves both concrete
      and trait object; hydration via `get_dyn`; startup-checked via `Injection`
      presence probes (ADR-0019 + ADR-0011 §Decision.3).
- [x] `ContextLayer`: `HeaderMapCarrier: ContextCarrier` (inbound), extract →
      `RequestContext`, `with_context` async scope, correlation echo (ADR-0012).
      OTel `.instrument()` deferred (increment 8); auth deferred (increment 9).
- [x] `ProblemDetail` (RFC 7807) + `AppError` → `IntoResponse`; `problem+json`
      404 fallback; sanitized 5xx.
- [x] Startup validation of handler DI (`validate_controllers` →
      `WebError::UnregisteredInjection`), fail-fast before serve.
- [x] `rust-boot-web` tests with `tower::ServiceExt::oneshot` (lib + 3 integration
      files) and `web-demo` sample routes (concrete + dyn injection, validation,
      404).
- [x] `Validated<Json<T>>` body validation (`validator`) → typed 400 field errors.

### Increment 6a — Data guard + SeaORM + sqlx ✅ (`c828bda`…`90fa295`)

- [x] `rust-boot-data`: `DataAccess` (owned `Tx`, marker `begin`/`commit`/
      `rollback` seam — no GAT), `TxState<D>` shared guard (RAII rollback
      delegated to native `Tx` Drop), `CrudRepo`, `Migrator` + `DataConfig`.
- [x] SeaORM starter (default): `SeaOrm` marker, `SeaTx`, pool via
      `ContextBuilder::register` (new core leaf API), `SeaCrudRepo<E>` generic
      CRUD, `SeaMigrator<M>` bridge, `MigrationLifecycle` gated on
      `data.migrate_on_start`.
- [x] sqlx starter: `Sqlx<DB>` marker over `Pool<DB>` /
      `Transaction<'static, DB>` — full parity via the boundary (ADR-0017).
- [x] Tests: fake-driver unit tests (guard state machine, drop-delegation,
      object safety) + 9 SeaORM and 5 sqlx real-sqlite in-process tests;
      web-demo live-verified (201 commit / 409 rolled-back both tables /
      400 before tx).
- Reconciliations made along the way (see `docs/plans/increment-6a-data.md`):
  `CrudRepo::Id` relaxed `Copy` → `Clone` (SeaORM `ValueType` has no `Copy`);
  `SeaCrudRepo::update` must promote `Unchanged` → `Set` (derive marks every
  field `Unchanged`; else UPDATE emits an empty SET and silently no-ops);
  `MigrationLifecycle` takes `M: Migrator + ?Sized` (dyn seam); starter
  markers use `PhantomData<fn() -> …>` because `MigratorTrait`/`Database`
  are `Send`-not-`Sync`.

### Increment 6b — Transaction macro + query sugar + Diesel (open)

- [ ] `#[transactional]` body-rewrite macro behind `experimental-transactional`
      (`#[tx_source]` / `#[participates]`), with `BootTask::spawn` integration
      (ADR-0018; refusal diagnostics defined in LLD-04 §5).
- [ ] `#[sea_repository]` / `#[finders]` query-derivation sugar (SeaORM-side,
      ADR-0004 §Decision.4).
- [ ] Diesel starter (re-sequenced from the v1 three-starter plan, ADR-0017
      sequencing note): needs its own boundary design pass — diesel-async has
      no owned, movable transaction handle; `rust-boot-data-diesel` remains a
      scaffold.
- [ ] Postgres testcontainers coverage (deferred with the Diesel pass).

### Increment 7 — HTTP client ✅ (`2cfe383`…`b6fdb56`) (LLD-07, ADR-0006/0012/0016)

- [x] reqwest-based client wrapper (`BootHttpClient` + fluent `Outbound` —
      `client.get(url).send()` IS the pipeline; `into_builder()` escape
      hatch pinned by test); outbound `HeaderMapCarrier` **newtype**
      (ADR-0016 amendment — direct impl is an orphan violation).
- [x] Outbound injection via core's `DefaultPropagator` (same engine as
      inbound): correlation/trace by default, whitelisted attributes,
      credentials only via host allow-list (exact match) or
      `TokenExchanger` (audience-scoped, fail-closed).
- [x] Timeouts + opt-in idempotent transport retries (default off,
      `try_clone` gate) + `ClientError` mapping (statuses are not errors);
      25 tests incl. local-axum-stub e2e for every leg.
- [x] web-demo `/propagate` → in-process backend echoes the received
      headers: live proof inbound correlation id == outbound injected one,
      bearer rides to listed hosts only.
- OTel-span trace source deferred to Increment 8 (same propagator seam,
  no API change).

### Increment 8 — Observability ✅ (`a37f1df`…`985ef69`) (LLD-08, ADR-0006 §5)

- [x] tracing subscriber init: env-filter (`RUST_LOG` > `log-filter`), JSON
      option, install-once guard, OTel layer + provider (`build_provider`
      public; OTLP/HTTP via reqwest iff `observability.otlp-endpoint` set —
      local-only provider still mints real W3C ids; sampling =
      parent-based always-on, documented).
- [x] OTel bridge: `request_span` continues inbound `traceparent` via the
      global W3C propagator reading through core's `ContextCarrier` (no
      http dep); `current_trace_ids` + `RequestContext::with_trace_ids`
      feed the ACTIVE SPAN's hex ids into context AND span fields; web
      `otel` feature (umbrella `web` enables it) instruments the handler;
      `BootTask` span capture already satisfied ADR-0009 from increment 4.
- [x] Metrics: Prometheus recorder installed by `init`
      (`prometheus_scrape()` for actuator/10 + tests);
      `http_requests_total{method,status}` + duration histogram via the
      facade in ContextLayer (paths deliberately not labels).
- [x] Redaction (ADR-0013): compile_fail doctest pinning secrecy's
      `SerializableSecret` block, `serialize_secret_redacted` helpers,
      SecurityContext derive-audit test.
- [x] web-demo live proof: `http_request{correlation_id, trace_id, span_id,
      http.method, path, service}` rendered on in-span log lines;
      `/propagate` traceparent carries the request's OTel trace.
- [x] Actuator `/env` secret redaction shipped in increment 10 (key patterns +
      URL userinfo).
- [x] Messaging carrier binding shipped in increment 12 (`MessageHeaders`,
      publish/consume, loopback dummy); a **broker** remains v2/ADR-gated.
- [ ] Deferred: dylint-style `.expose_secret()` scan (optional — the serde path is
      already a compile error).

### Increment 9 — Security ✅ (`cc8faa8`…`4000406`) (ADR-0013, thin per HLD-01 N5)

- [x] Auth extraction primitives: `Bearer` (scheme-validated parse of the
      `Authorization` value into a `SecretString` token; `!Clone`/`!PartialEq`
      at the credential level, Debug redacts, `AuthError` carries no secret),
      `RequireAuth` presence guard, `CurrentUser` bearer extractor
      (both `FromRequestParts`, `Rejection = AppError` → 401 problem+json).
- [x] `SecretString` helpers: `mask_authorization_header` diagnostic masker
      (serde redaction helpers already shipped with increment 8 in
      observability — not duplicated); no internal secret wrapper (ADR-0013).
- [x] Wiring verified, not rebuilt: inbound `SecurityContext` population was
      already live via `DefaultPropagator::extract` (increment 5) — step 3
      corrected the stale "deferred" module doc; outbound forwarding already
      lived in http-client (increment 7). New tests prove extractor ⇄
      context round-trip.
- [x] web-demo `/admin/{public,any,secret}` + live leak check: bearer token
      absent from every response body (200 echoes scheme word only).
- Scope held: NO token validation, NO roles/`Principal` model, NO `AuthLayer`
      middleware — any of those needs its own ADR (they reopen HLD-01 N5).
- Finding (recorded, not patched in core): `secrecy` 0.10 implements
      `Clone for SecretString`; ADR-0013's "deliberately does not implement
      `Clone`" claim is factually wrong about the pinned crate. The real
      leak discipline is Debug/serialize redaction. ADR-0013 gets an
      implementation note; `Bearer` keeps `!Clone` at its own level.

### Increment 10 — Actuator ✅ (`54625f8`…`aff2b10`) (LLD-05)

- [x] `/actuator/health` (`?group=liveness|readiness`, 503-on-Down),
      `/info` (app-registered `AppInfo`), `/env` (redacted — key patterns
      AND URL-userinfo scrubbing under benign keys), **`/components`**
      from the descriptor slices (`/beans` renamed — scope call: the
      registry's vocabulary is components, not beans), `/metrics`
      (Prometheus text via `prometheus_scrape()`, 503 without recorder).
- [x] Core `HEALTH_INDICATORS` slice (protocol-agnostic per LLD §6):
      `HealthIndicator` trait + const descriptor + `aggregate_health`
      (Down > OutOfService > Up > Unknown severity order); registration
      via plain linkme static (no macro this increment); no instance
      downcasting anywhere (ADR-0008).
- [x] Opt-in mounting: standalone `router(Arc<AppContext>)` nested by the
      app (reconciles LLD §1's "ordinary #[controller]s" — that would
      force actuator→web deps + auto-mount for every linker).
- [x] web-demo live-verified: real DB readiness probe (`SELECT 1`),
      process-only liveness probe, zero secret leaks across outputs;
      fixed the `200xx` status-class label slip → `2xx` (Prometheus
      convention).
- [x] Actuator authn/z: documented position — no built-in auth; exposure
      is the app's composition decision (LLD-05 §6).

### Increment 11 — Autoconfigure modules ✅ (`1f6348b`…`bb083a1`) (LLD-02 §2)

- [x] `AutoConfigureModuleDescriptor` — conditions are **TypeId-keyed**
      (`Dependency`) not the sketch's strings (ADR-0008 amendment);
      `order` + name tie; const-constructible; `AUTOCONFIGURE_MODULES`
      slice + `condition::<T>()` in core.
- [x] Assembly-time evaluation **before** graph validation (the checklist's
      "after" was wrong ordering — modules must land in the same
      validation pass, which requires running first): `(order,name)` sort,
      back-off ⇒ skip, unmet requires ⇒ named `Missing`, `provides` +
      actual registrations chain into the known set; `ContextBuilder::add`
      / `known_types` surface; `register` receives `&Config` (amendment —
      the original signature couldn't read values).
- [x] Starter wiring behind `#[cfg]`: **real content only** —
      `http_client` module (default `BootHttpClient` from
      `context.propagation` + `http-client.*`; app client backs off).
      Empty placeholder modules deliberately skipped; `observability::init`
      stays app-invoked (linked crate must not install global subscribers).
- [x] Mutual exclusion: `compile_error!` ×3 in autoconfigure; umbrella
      maps `data-*` onto it; verified (`cargo check
      -p rust-boot-autoconfigure --features data-seaorm,data-sqlx` fails
      with the named message).
- [x] `ContextConfig` (`#[config(prefix = "context")]`, core) now feeds
      `build_root_router`'s propagator — web echo/headers/authorization
      values come from config (web test proves echo=false via config).
- [x] Cross-rlib linking documented: binary-side `#[used]` fn-pointer
      anchor pins the registration CGU (LLD-02 §2.4 — discovered when the
      module's slice entry silently vanished without it).
- [x] web-demo: hand-built client deleted; `/propagate` live-verified on
      the auto-configured client (bearer forward from config allow-list).

### Increment 12 — Messaging dummy + test harness ✅ (`ec2fbe5`…`65a1e60`)

- [x] `rust-boot-messaging`: traits + dummy no-op implementation (v1 scope).
      `MessageHeaders` (`ContextCarrier`, keys canonicalised — the propagated
      names are HTTP header names), `MessageEnvelope` (+ JSON self-describing
      `content-type`), `MessageHandler` (object-safe async), `MessageError`,
      `publish_headers`/`publish_from_current`/`consume_context`, and
      `LoopbackBus` (inline delivery in subscription order, per-handler results,
      ambient capture at publish). **Still no broker** — LLD-08 §4's
      "real transport + its own ADR" gate is untouched, and no autoconfigure
      module defaults the dummy.
      Scope call recorded: the credential rule (HLD-04 §7) is enforced
      *structurally in both directions*, not by policy — publish has no
      credential argument, and consume extracts through a no-credential carrier
      view because core's `extract` honours an inbound `authorization` header
      (right for HTTP, forgeable for a message). Tests assert both against an
      allow-everything policy so config cannot regress it.
- [x] `rust-boot-test`: slice harness, mock seams, deterministic config helper.
      - config helper: `test_config()`/`isolated_config()` over the new
        `ConfigBuilder::no_files()` — the 13 hand-rolled "isolated" configs in
        the workspace were only *accidentally* isolated (file sources always
        merged from cwd).
      - mock seams: `TestApp::replace`/`replace_dyn` (core
        `ContextBuilder::exclude/replace/replace_dyn`, override-exempt leaves) +
        `mockall` re-export; `#[automock]` + `replace_dyn` proven end-to-end.
      - slice harness (HLD-03 §6 tier b, **no proc-macro**):
        `slice_to(seeds)` closes over `ComponentDescriptor::deps` by TypeId and
        excludes the rest; `web_slice()`/`web_slice_to(&[names])` seed from the
        `CONTROLLERS` slice and *also* narrow the mount set (a pruned
        collaborator of an unpruned controller would otherwise fail validation).
        `TestServer` serves the real layered router in-process
        (`build_root_router_selecting`, `.nest`/`.merge`, `.bearer`/`.json`/
        `.correlation`, `.is_problem`).
      - dogfooded: `rust-boot-actuator`'s two test binaries now run on it (7
        oneshot sites gone, two ambient-config reads gone).
- [x] Deferred, recorded rather than faked: `@DataJpaTest` in-memory-DB helpers
      (harness carries no data deps → 6b), `#[web_slice]` attribute sugar (6b
      macro pass), and the **axum-rejection → ProblemDetail gap** found by these
      tests (lld/03 §9 → increment 13).

### Increment 13 — Umbrella & release polish ✅ (step 1 `bffcf50`, step 2 `ca3bac3`, step 3 `d579379`, step 4 `a3e9d5b`, step 5 docs sync)

- [x] **Rejection → `ProblemDetail` normalizer** (`lld/03 §9` closed): `ProblemLayer`
      inside `ContextLayer`; only `>= 400` and only when not already
      `application/problem+json` (idempotent, and that check is the documented
      opt-out); declared-oversized bodies are neither read nor rewritten; 4xx keeps
      the rejection text as `detail`, **5xx drops it** (same non-leak rule as
      `AppError::Internal`); `allow`/`retry-after`/correlation echo survive.
      Type-preserving by rebuilding `axum::body::Body` rather than a
      `MapResponseBody` combinator. 14 tests; increment 12's deliberately-failing
      gap assertion was flipped to the fixed invariant.
- [x] **`web-demo` lib split + real tests**: `src/{lib,app,model,bootstrap,health,controllers,backend}.rs`,
      thin `main.rs`, `web_demo::{pin_registrations,config,config_overlaying,builder,builder_with,app_router,started_context}`.
      18 tests in `tests/app.rs` cover the previously curl-only claims (atomic
      rollback of both inserts, validation-before-tx, allow-listed bearer, admin
      presence/scheme 401s, no secret in any response, health groups, `/env`
      redaction, descriptor slices present). New wrinkle documented: moving
      descriptors from binary CGUs into an rlib makes them link-optional
      (LLD-02 §2.4), hence `pin_registrations()` — and the suite asserts the
      slices are populated so an anchoring regression fails loudly.
- [x] **Feature matrix / CI**: `ci.sh` (12 gates, `--quick`, `--live`) is the single
      definition of green; `.github/workflows/ci.yml` calls it (+ an MSRV job that
      reads `rust-version` from `Cargo.toml`). Includes the mutual-exclusion
      **negative** check and `cargo package --list` metadata lint.
- [x] **Packaging**: `LICENSE-MIT`/`LICENSE-APACHE` (Apache fetched verbatim and
      checksum-verified; MIT body verified against SPDX), `[workspace.package]`
      metadata inherited by all 15 crates, `publish = false` on the data-diesel
      stub + examples. `cargo package` warnings: none.
- [x] **MSRV 1.89** — derived from the resolved graph (uuid 1.29 is the binding
      constraint) **and compile-verified** (`rustup run 1.89 cargo check --workspace
      --all-targets` green). `ci.sh` reports UNVERIFIED instead of passing silently
      when the toolchain is missing.
- [x] **Docs**: ADR index written from the files (19 ADRs + a divergence log of the
      7 amendments/notes where code moved past the accepted text), `lld/README.md`
      status block + cross-doc type index corrected to shipped names (it still
      listed `FeatureSet`, `GraphError`, `SingletonStore`, `CorrelationConfig`,
      `ContextKey`, `Enabled`), README status/quickstart/housekeeping/License.
- [x] **Found while adding the gates** (each previously invisible):
      `rust-boot-data-diesel` did not compile standalone (upstream
      `diesel-async` feature gap — workspace unification masked it);
      ~20 broken intra-doc links across 9 crates, including two links from the
      proc-macro crate to a crate it cannot depend on; 4 clippy warnings in macros
      test fixtures; `#[allow]`-less `cargo doc --document-private-items` failures;
      and **ADR-0018 was accepted-but-unbuilt** — the `experimental-transactional`
      feature gates no code, now recorded in the ADR and the index rather than
      discovered later.
- [ ] **Still open (recorded, not silently dropped)**: `#[rust_boot_framework::main]` cannot
      take `register`/`register_dyn` (web-demo still uses `run_with`); a
      rejection-normalizing **panic** safety net (`catch_unwind`) remains unbuilt —
      `ProblemLayer` only rewrites responses that actually come back; per-starter
      guide docs; `#[web_slice]` / `#[transactional]` / `@DataJpaTest` helpers in 6b.

---

### Post-13 fix (2026-12-12) — `#[main]` destructor bypass ✅

Raised by re-reading `design-and-code-analysis.md` §4.3 against current code: the
finding was still valid (unchanged since the review, only the cited line numbers had
moved).

- [x] `#[rust_boot_framework::main]` returns `std::process::ExitCode` instead of calling
      `std::process::exit(1)`, and drops the runtime **before** reporting, so
      outstanding tasks are cancelled and their state dropped — the case that matters
      is ADR-0015: a transaction guard's rollback lives in `Drop` because the guard
      must never await. Status is still 1 on failure, so no supervision contract moves.
- [x] The macro's own diagnostic stopped *recommending* the anti-pattern ("report
      errors via Lifecycle hooks or process::exit").
- [x] `examples/web-demo/src/main.rs` fixed for the same class of bug, in app code
      rather than macro code: it called `process::exit(1)` while
      `let _obs = observability::init(..)` was alive, so `ObservabilityGuard::Drop`'s
      `force_flush()` never ran — spans were discarded exactly on the failure path.
- [x] New `rust-boot-macros/tests/main_exit.rs`: one sequential test (per-binary
      globals discipline) asserting success ⇒ `SUCCESS` + body ran; failure ⇒
      `FAILURE` + the parked task reached its await + its guard's `Drop` ran.
      **Negative control verified**: restoring `process::exit(1)` makes the test binary
      terminate (`process didn't exit successfully … exit status: 1`) instead of
      reporting — the harness cannot even observe the failure.
- [x] Docs: analysis doc §4.3 + P1.2 + P0.2 marked with evidence, a currency banner
      added at the top (its "40 tests / Increment 4" framing is 9 increments stale);
      `lld/01` §1.1 bootstrap sketch rewritten to the shipped shape (it still showed
      `BootError`, `FeatureSet`, `assemble()`) plus a new §1.2 stating the rule;
      progress-plan §6 gains constraint #10.
- [x] Test-count note: 262 → 263 workspace tests.
- [x] Verified live, not just in tests: `hello-world` under **Ctrl-C** ⇒ exit **0**
      with stop hooks running (`[shutdown] goodbye from rust-boot`); `web-demo` with a
      poisoned `RUST_BOOT_DATA__MIGRATE_ON_START=maybe` ⇒ exit **1**, no panic, named
      `configuration error: … invalid type: found string "maybe", expected a boolean`,
      and the observability guard now drops (flushes) rather than being abandoned.
- [ ] **Found while verifying, deliberately NOT fixed here** (pre-existing config gaps,
      unrelated to exit status; both belong to a config pass alongside analysis-doc
      §4.4):
      1. **An env var cannot address a hyphenated config prefix.**
         `RUST_BOOT_HTTP_CLIENT__USER_AGENT=…` never reaches the `http-client` section
         (`/actuator/env` shows only the TOML-derived `timeout-ms`), because the nesting
         separator yields `http_client` ≠ `http-client`. A kebab-case prefix is
         therefore silently un-overridable from env/CLI — and *silent* is the problem.
      2. **Invalid UTF-8 in a `RUST_BOOT_*` variable panics** (exit 101) instead of
         surfacing a `ConfigError`, so a mangled shell variable becomes a crash rather
         than a named config failure.
- [ ] **Not done here, deliberately** (the review's other claims — §4.1 clippy counts,
      §4.4 relaxed binding, §3.1 LTO/doctest exposure, §5 recommendations — were **not**
      re-audited; §4.3 only). A full re-audit of that document against increments
      5–13 is worth its own pass.

---

### Post-13 follow-up (2026-12-12) — file-driven config sample in web-demo ✅

Prompted by "is env/toml override actually working, and where does web-demo set
config?" — the answer was *partly*, and there was no file at all: every value came
from a `toml_str` literal, which **shadows** any `application.toml`/`.yml` because
programmatic layers sit above file layers.

- [x] `examples/web-demo/application.yml` — the demo's tunables (`app.greeting`,
      `data.migrate_on_start`, `observability.service_name`, `http-client.timeout_ms`,
      `context.propagation.authorization.{enabled,allowed-hosts}`), commented with what
      each does and the precedence ladder. Only the fake `secrets`/`datasource`
      redaction bait stays in code, on purpose: committing even pretend secrets to a
      config file is the habit the framework should not model.
- [x] `config_overlaying()` pins `.dir(env!("CARGO_MANIFEST_DIR"))` so the file is
      found from **any** cwd (`cargo run -p web-demo` from the workspace root, and
      `cargo test -p web-demo`, which is why the earlier "no file exists" state was
      also a silent cwd landmine). A real app leaves `dir` at its default.
- [x] `.yml` only — `.yaml` is **not** read by the loader; adding it was reverted on
      request, so `application.yaml` would silently do nothing. Recorded.
- [x] Proven, not assumed: same binary, run from `/tmp` — file value applies;
      `RUST_BOOT_APP__GREETING` beats the file; `--app.greeting` beats env; **editing
      the file and restarting changes the response with no rebuild**; flipping
      `enabled: true → false` in the file stops the bearer riding to the backend
      (`/propagate` → `authorization: <absent>`).
- [x] Tests: `hello_uses_the_greeting_from_application_yml` replaces the
      default-impl assertion, so the file being read is now a regression (18/18 pass);
      `/actuator/env` test updated for the file's key spelling.
- [x] **New finding while doing this** (the nastiest of the config set): nested serde
      types get **no** relaxed-binding aliases. `allowed_hosts:` in the file bound to
      nothing — the policy structs are `#[serde(rename_all = "kebab-case")]` +
      `#[serde(default)]` without `deny_unknown_fields`, so it was a *silent no-op*
      that only surfaced because a behavioural test caught it. The file now documents
      the per-layer spelling rule and `lld/02` §3 states it as a table.
- [x] Docs: `lld/02` §3 rewritten from a vague placeholder into the real source list,
      precedence ladder, nesting rules, per-layer alias table and open gaps; README
      quickstart gained a config block; `web_demo` docs list the three override layers.

---

### Increment 14 — Authentication: principal + JWT (2026-12-13, ADR-0020) ✅

Narrows HLD-01 N5 instead of deleting it: **authentication** and **per-handler role
guards** ship; pointcut-style method security remains out of scope.

- [x] `rust-boot-security/src/principal.rs` — `Principal { subject, roles, authorities }`
      and the validated `Role` newtype (`ROLE_`/`SCOPE_` stripped once at the boundary;
      non-empty, ≤ 128 chars, no whitespace). Roles vs. authorities stay separate, so
      `has_role`/`has_authority` mirror Spring instead of relying on prefixes.
- [x] `authn.rs` — `Authenticator` trait (`async_trait`, `Arc<dyn Authenticator>` state)
      and `AuthError` → `AppError::Unauthorized` (**401 only**). `AuthError` carries claim
      *names*, never token bytes (ADR-0013).
- [x] `jwt.rs` (feature `jwt`, `jsonwebtoken 12` + `rust_crypto`) — `JwtConfig` bound from
      required `security.jwt.*`; `JwtAuthenticator` with an alg allow-list checked from the
      raw JOSE header (`none` rejected explicitly), `exp`/`nbf`/`iss`/`aud`/required claims,
      configurable `roles-claim`/`scope-claim`. Missing claim ⇒ 401 `MissingRoles`; present
      but empty ⇒ authenticated principal denied later (403). **Exactly one key source**
      (`jwks-url` | `public-key` PEM | `secret`) or `JwtInitError` at startup.
- [x] `jwt.rs` JWKS — `JwksSource` seam + `JwksCache` (TTL, single-flight refresh via
      `last_attempt` stamped before the fetch, stale-key fallback on fetch failure,
      `kid`-less tokens accepted only for a single-key set); `HttpJwksSource` under
      `jwt-jwks`.
- [x] `middleware.rs` — `require_authenticated` (`from_fn_with_state`): one authentication
      per request, principal inserted into extensions; mount with `route_layer` so unmatched
      routes stay 404.
- [x] `extractors.rs` — `Principal` and `RequireAnyRole<R: RoleSet>` (`FromRequestParts`):
      missing auth ⇒ 401, missing role ⇒ 403.
- [x] Umbrella features `security-jwt` / `security-jwt-jwks`; `ci.sh` matrix + a
      `-p rust-boot-security --features jwt-jwks` test step; default `security` feature stays
      extraction-only (no `jsonwebtoken`/`reqwest`).
- [x] Tests: `tests/jwt.rs` (HS256 happy path, expiry, `alg:none`, missing-vs-empty grants,
      missing `sub`, wrong `iss`/`aud`, configurable claim names, static RSA PEM from YAML,
      key-source validation, `kid` selection, `Arc<dyn Authenticator>`), `tests/jwks_http.rs`
      (in-process endpoint, one fetch across repeat requests, unknown-`kid` 401 with no refetch).
- [x] Docs: **ADR-0020**, HLD-01 N5/N6 + architecture table, HLD-03 §2.2, HLD-04 (principal
      is request-local), LLD-09 (new), LLD-06 mapping rows, README Security row, analysis
      docs §12, `web-demo/application.yml` sample `security.jwt` block.

---

### Increment 15 — Browser sessions + CSRF (2026-12-22, ADR-0022) ✅

- [x] `rust-boot-security` feature `session`: opaque 244-bit `HttpOnly` session
      id (the cookie carries no identity), `Session`/`SessionStore` seam
      (`register_dyn`), `InMemorySessionStore` for dev/tests, `SessionManager`
      (create/rotate/destroy + cookie rendering), `SessionAuthenticator`
      (produces the same `Principal` as JWT), `SessionConfig`.
- [x] `CsrfGuard` double-submit middleware (`require_csrf`) on unsafe methods
      when cookie auth is in play; stateless clients bypass by header; a
      rejection is 403, never 401. Constant-time compare (`subtle`).
- [x] Umbrella feature `security-session`; `examples/session-demo`;
      `TestRequest::cookie`/`.csrf` harness helpers; no cookie is ever
      propagated outbound (ADR-0006/0012 restated).
- [x] Persistent `SessionStore` remains backlog: the trait is the seam, and
      app-provided implementations (or later adapter crates) supply SQL/Redis.

### Increment 16 — Web hardening: security headers + declarative CORS (2026-12-22, ADR-0023) ✅

- [x] `rust-boot-web`: `SecurityHeadersConfig` (`security.headers.*`) with
      `X-Content-Type-Options`, `X-Frame-Options`, HSTS, `Referrer-Policy`, CSP
      (all defaulted, `enabled` switch), and `CorsConfig` (`security.cors.*`)
      building a validated `tower-http` CORS layer.
- [x] `harden_router` applies both **last/outermost**, after auth route layers
      and including the actuator. CORS is same-origin unless origins are
      configured; `*` + credentials is a startup error (never a runtime panic).
      Resolves LLD-03 §7.
- [x] Config is read from the merged `Config`, not a `linkme` config component:
      a downstream binary can drop the descriptor CGU, and hardening silently
      disappearing is the wrong failure mode.
- [x] `examples/sample-rust-boot` migrated off its hand-written CORS layer and
      `app.cors_allowed_origins`; preflight and foreign-origin integration tests.

### Increment 17 — Structured security audit events (2026-12-22, ADR-0024) ✅

- [x] `rust-boot-security::audit`: one target `rust_boot::security::audit`,
      fixed flat fields (`event`/`outcome`/`reason`/`subject`/`correlation_id`/
      `trace_id`), no credential material by construction.
- [x] Wired at the enforcement boundaries: auth middleware (401),
      `#[pre_authorize]` / `RequireAnyRole` (403), CSRF rejections, and session
      create/rotate/destroy. `AuthError::code` / `SessionError::code` are the
      stable reason vocabulary; `RequestContext` supplies correlation/trace ids.
- [x] Contract tests with a scoped capturing subscriber (target, fields,
      context ids, no bearer token rendered).

### Increment 18 — Request deadlines & named HTTP clients (2026-12-23, ADR-0025/0026) ✅

- [x] **Incoming deadline** (`rust-boot-web`): `ServerConfig`
      (`server.request-timeout-ms`, absent/0 = none), `RequestTimeoutLayer`
      (`tokio::time::timeout`), `AppError::Timeout` → 504 `problem+json`
      (kind `.../timeout`), wired inside `ContextLayer` and outside the router;
      tokio `time` feature. Expiry drops the handler future (downstream calls
      cancelled).
- [x] **Transport attributes** (`rust-boot-http-client`): builder methods for
      read timeout, pool idle/size, TCP keep-alive (duration/interval/retries),
      `TCP_NODELAY`, HTTP/2 keep-alive, `http-version` enum, redirect policy,
      referer; `Outbound::timeout` per-call override.
- [x] **Config model**: `HttpClientSettings` (18 fields, snake_case primary +
      kebab aliases, `deny_unknown_fields`, `0` = unset) with `merged_over` /
      `apply`; top-level defaults live under `http-client.settings` (the legacy
      flat spelling still binds as a lower-precedence base); `HttpConfig` gains
      `clients: BTreeMap<String, NamedClientConfig>`; extraction errors
      propagate instead of `unwrap_or_default`.
- [x] **Named clients** (ADR-0027): each entry is `base-url` + `settings` +
      optional `client-cert`/`client-key`/`ca-cert` **file paths**, read and
      parsed at startup (relative paths resolve against `Config::dir()`; a
      `Config` now carries the directory its files came from). `HttpClients`
      is one registry component whose `get(name)` returns a `HttpClient` handle
      (`get/post/…` join the base URL), so app code never hand-plumbs
      propagation. A second autoconfigure module (`http-client-named`, order
      201, backs off on `HttpClients`) registers one merged client per name,
      nothing when empty. `BootHttpClientBuilder` gained
      `identity_pem`/`add_root_certificate_pem`/`use_rustls_tls`.
- [x] Tests per LLD-03 §10.5 / LLD-07 §6.7 (504 + problem+json, layer order,
      inheritance, back-off, invalid key, redirect cap, per-request timeout);
      web-demo config exercises a named client and the server deadline.
      `cargo fmt`, `clippy -D warnings`, and `cargo test --workspace` green
      (406 tests).

### Increment 19 — Secret management (`rust-boot-secrets`, ADR-0030) ✅ (2026-12-25)

Closes the design+implementation path for issue #4 with `secret-vault 3.4.0` as the
backend, keeping secrets out of ordinary configuration (ADR-0030, HLD-05, LLD-11).

- [x] **New `rust-boot-secrets` boundary crate** (`Cargo.toml` member; umbrella
      `secrets` feature + `secrets-aws`, `secrets-gcp`, `secrets-azure`,
      `secrets-vault`, `secrets-memory-encryption`):
      - `SecretRef` (non-sensitive locator; string or `{ secret-ref: … }` mapping,
        optional `version`/`namespace`/`required`/`auto-refresh`/`allow-in-snapshots`);
      - `SecretManager` object-safe async trait (`get`/`require`/`refresh`/`warm_up`/
        `start_auto_refresh`/`stop_auto_refresh`/`registered_refs`);
      - `SecretString` is the existing `rust_boot_core::SecretString` (ADR-0013);
      - `SecretError` with `NotFound`, `NotUtf8`, `InvalidRef`, `Config`, `Vault`;
      - `InMemorySecretManager` for deterministic tests/`TestApp::replace_dyn`.
- [x] **`secret-vault` adapter** (`SecretVaultManager`): pinned
      `secret-vault = "=3.4.0"` and `secret-vault-value = "=1.0.4"`; type-erased
      `SharedSource` + `BoxedEncryption` over one concrete
      `SecretVault<SharedSource, BoxedEncryption>`; lazy `OnceCell` initialization so
      async source constructors (AWS/GCP) never touch the sync `AutoConfigureFn`;
      `RwLock` + `refresh_lock`; `add_secret_ref` + `refresh_only_not_present` for
      lazily requested refs (rolled back when a new ref fails to load);
      `into_secret_string` rejects non-UTF-8 with `NotUtf8`.
- [x] **Providers/encryption**: base env (`InsecureEnvSource`) + files (`FilesSource`,
      relative `root-path` resolved against `Config::dir()`); `aws` (async source +
      optional region), `gcp` (`gcp-secretmanager` + `gcp-tls-roots`), `vault`
      (`VAULT_*` env + optional mount/read-metadata), `azure` (`azure-keyvault` +
      application-supplied `TokenCredential` through
      `SecretVaultManager::with_azure_credential`); `memory-encryption` uses
      `secret-vault/rustcrypto` (`SecretVaultAeadEncryption::<RustCrypto>`).
- [x] **Configuration** `secrets.*` (`#[config(prefix = "secrets", strict)]`):
      `provider` (default `env`), `encryption` (default `none`), `refs`,
      `refresh-interval-secs`, `eager-refresh` (default true), plus per-provider
      sections; provider-specific validation is fail-fast (`aws.account-id`,
      `gcp.project-id`, `azure.vault-url`).
- [x] **Auto-configuration** `rust-boot-autoconfigure/src/secrets.rs`: module
      `rust-boot:autoconfigure:secrets` at order `50` (before cache 150 / http-client
      200), provides/backs off on `dyn SecretManager + Send + Sync`; feature-aware
      `ContextError::Config` when a selected provider/encryption is not compiled in.
      `SecretVaultLifecycle` (`#[component(lifecycle)]`) warms up and starts/stops the
      periodic refresher in `AppContext::start`/`stop`; lazy `get` keeps correctness
      independent of hook order. Umbrella hidden anchor
      `AUTOCONFIGURE_SECRETS`.
- [x] **Workspace MSRV** moved from `1.94` to `1.99` in `[workspace.package]`
      (`secret-vault 3.4.0`'s declared floor); README housekeeping updated; CI reads
      the value from `Cargo.toml`. `ci.sh` packaging/matrix/test lists include
      `rust-boot-secrets` and the secrets feature combinations.
- [x] **Tests** (no cloud network needed): 14 unit tests in `rust-boot-secrets`
      (`config`, `secret`, `memory`), 9 integration tests
      (`tests/manager.rs`: mock source, missing required/optional, non-UTF-8, relative
      files root, manual refresh/rotation, auto-refresh with `auto_refresh` refs,
      AEAD round-trip or feature-off config error, lifecycle start/stop,
      `TestApp::replace_dyn`), and 6 integration tests in `rust-boot-autoconfigure`
      (`tests/secrets.rs`: default registration, config refs, app-manager back-off,
      strict config, feature-off errors, AWS account-id validation under feature).
- [x] **Sample integration** (`examples/sample-rust-boot`): `application.yml` keeps
      the user-facing shape
      `http-client.clients.downstream-mtls.{client-cert,client-key,ca-cert}:
      { secret-ref: <name> }` and declares `secrets.provider: files`,
      `secrets.files.root-path: secrets`, `secrets.refs`. `secrets/` FileSource files
      supply the values (`certs/client.crt`, `certs/client.key`, `certs/ca.crt`).
      `rust-boot-autoconfigure::http_client` gained public `TlsPath`,
      `NamedClientTlsPaths`, `resolve_tls_secret_refs` and `build_named_clients`;
      `src/lib.rs` resolves the refs through `SecretManager`, builds the named
      registry with the resolved paths, and registers it so the `http-client-named`
      module backs off. Dockerfile copies `/app/secrets` and compose mounts the demo
      PKI at `/app/certs`. Sample tests assert the three config fields are
      `TlsPath::SecretRef(...)`, the manager resolves the three values, and the
      registry builds.
- [x] **Docs**: ADR-0030, HLD-05, LLD-11, LLD-07 helper note, ADR index, LLD index,
      HLD-01 crate layout/graph, sample README/ARCHITECTURE, README.
- [ ] **Deferred** (recorded in ADR-0030 / HLD-05 §11): `#[secret_ref]` resolved
      `SecretString` config fields (needs an async pre-build phase), binary secret
      values, KMS envelope encryption, Azure `azure_identity` convenience wiring,
      actuator secret metadata/health indicator.

### Messaging broker adapters (issue #29, ADR-0031) — implemented (2026-12-25)

The design and Phase 0–4 implementation are in place behind Cargo features. The
authoritative plan is `rust-boot-messaging-implementation-plan.md`; real-broker
integration tests remain env-gated.

- [x] **ADR-0031** — `docs/decisions/0031-messaging-broker-adapters.md`: wrapper-only
      adapters, one boundary crate (no `rust-boot-messaging-core`, no per-provider
      crates), crate selections, feature taxonomy, capability/ack/retry/DLQ/security
      rules, explicit provider selection, no auto-registration in v1.
- [x] **HLD-06** — `docs/hld/06-messaging.md`: architecture, programming model,
      capabilities, security/propagation, configuration, delivery semantics, provider
      matrix, testing strategy, goals/non-goals.
- [x] **LLD-12** — `docs/lld/12-rust-boot-messaging.md`: concrete types
      (`MessageTransport`, `MessagingCapabilities`, `ConsumeOptions`, `Subscription`,
      `MessageTransportExt`, `AcknowledgementMode`, `DeliveryMetadata`,
      `Acknowledger`, `ReceivedMessage`, `DeliveryHandler`, `RetryPolicy`,
      `DeadLetterPolicy`, `MessagingProvider`, `transport_from_config`), config
      structs, per-broker mapping, security, tests and build prerequisites.
- [x] **Cross-doc sync:** ADR index (`docs/decisions/README.md`), LLD index
      (`docs/lld/README.md`), HLD-04 §7, LLD-08 §4, HLD-01 crate table/graph, LLD-02
      feature sketch, LLD-06 mapping row; security backlog provisional ADR numbers
      shifted to 0032–0035 because messaging took 0031.
- [x] **Manual review** of the design docs (owner approved 2026-12-25).
- [x] **Phase 0 shared contract:** `transport.rs` (`MessageTransport`,
      `MessagingCapabilities`, `ConsumeOptions`, `Subscription`, `MessageTransportExt`),
      `delivery.rs` (`AcknowledgementMode`, `DeliveryMetadata`, `Acknowledger`,
      `ReceivedMessage`, `DeliveryHandler`), `retry.rs` (`RetryPolicy`,
      `DeadLetterPolicy`, DLQ header constants), `provider.rs`
      (`MessagingProvider`, `transport_from_config`), `config.rs` (all broker and
      consumer config structs), `dispatch.rs` (context restore, retry loop, DLQ
      publish); `envelope.rs` additions (`key`, `from_parts`, `MessageError`
      `Transport`/`Ack`/`Config`, `#[non_exhaustive]`).
- [x] **Kafka + Confluent:** `broker/kafka.rs` over `rdkafka` 0.40 with producer,
      consumer loops, manual ack, retry/DLQ, partition extension, config mapping.
- [x] **RabbitMQ:** `broker/rabbitmq.rs` over `lapin` 4.13 (AMQP 0-9-1, confirms,
      manual ack/nack, topology declaration, header/properties mapping).
- [x] **AMQP 1.0 + ActiveMQ:** `broker/amqp.rs` over `fe2o3-amqp` 0.18; `activemq`
      feature alias.
- [x] **Pulsar:** `broker/pulsar.rs` over `pulsar` 6.9.1 (subscriptions, ack/nack,
      partition key, auth token).
- [x] **IBM MQ:** `broker/ibm_mq.rs` over `mqi` 0.4.1 with `dlopen2` runtime loading,
      blocking worker threads, syncpoint commit/backout, property mapping; queue
      destinations supported, topic destinations deferred with a named config error.
- [x] **Optional schema registry:** `schema_registry.rs` (`build_settings`) behind
      `kafka-schema-registry`; `schema_registry_converter` pinned to `=6.0.0` with
      `futures`, `avro`, `json`, `rustls_tls` (6.1.0 would require `regex ^1.13.2`,
      conflicting with `valkey-glide`/`glide-core` pin `regex =1.13.1`).
- [x] **Umbrella features:** `rust-boot-framework/Cargo.toml` adds `messaging-kafka`,
      `messaging-confluent-kafka`, `messaging-kafka-schema-registry`, `messaging-amqp`,
      `messaging-activemq`, `messaging-rabbitmq`, `messaging-pulsar`,
      `messaging-ibm-mq`.
- [x] **CI/docs:** `ci.sh` adds per-feature messaging checks, `--all-features` tests
      and an MSRV `--all-features` check; `.github/workflows/ci.yml` installs
      `cmake libssl-dev pkg-config`; framework docs.rs metadata excludes native
      messaging broker features.
- [x] **Verification:** `--all-features` compiles; 72 messaging unit tests pass;
      default build keeps 50 tests; clippy `-D warnings` clean on default and
      `--all-features`; see below for workspace verification.
- [x] **Kafka real-broker integration test:** `tests/common/mod.rs` +
      `tests/it_kafka.rs` (env-gated by `RUST_BOOT_MESSAGING_IT=1`, feature
      `integration-tests` + `kafka`, `testcontainers` dev-dependency,
      `apache/kafka:3.9.0` KRaft container on host port 19092 by default). Verified
      end-to-end against Docker: automatic round trip + `emit_json` context,
      headers/content-type/key, authorization stripping, manual ack, manual
      nack/redelivery, retry policy, producer-side DLQ, `Subscription::close()`.
- [x] **RabbitMQ real-broker integration test:** `tests/it_rabbitmq.rs` with
      `rabbitmq:4`, default exchange, declared queue/topology, running the shared
      `run_conformance` suite. Verified against Docker.
- [x] **AMQP 1.0 / ActiveMQ real-broker integration test:** `tests/it_amqp.rs` with
      `apache/activemq-artemis:2.44.0` (AMQP port 5672), running the shared suite.
      Verified against Docker.
- [x] **Pulsar real-broker integration test:** `tests/it_pulsar.rs` with
      `apachepulsar/pulsar:4.0.5` standalone, waiting for
      `Created namespace public/default`; verified against Docker.
- [x] **Pulsar stack-overflow fix found by the IT:** removed the `telemetry` feature
      from the `pulsar` dependency; its tracing wrappers overflowed the default 2 MiB
      Tokio worker stack in debug builds.
- [x] **Sample app Kafka integration (`examples/sample-rust-boot`):**
      `app.analytics.{enabled,topic}` + `messaging.*` config; `AnalyticsPublisher`
      publishes `{ user_id, downstream_url }` on every Downstream A/B click; the
      in-app consumer logs `analytic event received` with the same details; Kafka
      service added to `docker-compose.yml` (dual listeners `kafka:29092` and
      `localhost:9092`); backend compose env
      `RUST_BOOT_MESSAGING__KAFKA__BROKERS=[kafka:29092]`; verified end-to-end with
      `RUST_BOOT_MESSAGING_IT=1 cargo test -p sample-rust-boot --test analytics_kafka`
      against the compose Kafka container, including the two downstream endpoints.
- [x] **Audit fix:** upgraded the dev-only `testcontainers` dependency from
      `0.23.3` to `0.29.2`; `0.23` pulled `tokio-tar 0.3.1`
      (RUSTSEC-2025-0111, no fixed upgrade), while `0.29.2` uses `tar 0.4.47`.
      `cargo audit` no longer reports RUSTSEC-2025-0111 and only shows the
      pre-existing allowed warnings for `chrono` and `unsafe-libyaml`.
- [x] **Kafka adapter cleanup found by the sample:** separate producer and consumer
      `ClientConfig`s so producer instances no longer receive consumer-only properties
      (`group.id`, `enable.auto.commit`, `auto.offset.reset`).
- [ ] **Deferred:** real-broker integration test for IBM MQ, IBM MQ topic destinations,
      broker auto-configuration.

### Security enhancement roadmap (issue #7, Phase 2+)

Source of truth: `docs/plans/security-enhancement-issue-7.md` (phased ledger +
logical ADR map). Phase 1 is complete; the remaining requirements, in dependency
order. ADR numbers are provisional until written.

- [ ] **OIDC RP login flow** (ADR 0032 provisional; 0028/0029 are cache, 0030 is secrets, 0031 is messaging): discovery, code + PKCE, state/nonce,
      logout, and the session/OIDC auto-configuration module. `LLD-09` stays the
      home until it lands; split `LLD-10` afterwards.
- [ ] **Session store persistence** (amend ADR-0022, or a new ADR if shipped
      in-tree): SQLx/SeaORM store, table schema/migration hook, atomic `touch`,
      expired-row sweep. The trait stays in `rust-boot-security`.
- [ ] **Multi-scheme authentication** (ADR 0033 provisional): ordered
      `CompositeAuthenticator` chain + `ApiKeyAuthenticator` (constant-time
      hashed keys, `SecretString` config).
- [ ] **Multi-issuer JWT** (amend ADR-0020): `iss → key source` map replacing
      "exactly one key source".
- [ ] **Remote token strategies** (ADR 0034 provisional): OAuth2 introspection (RFC 7662)
      and DPoP (RFC 9449), sharing `BootHttpClient` + secrets + TTL cache.
- [ ] **Resource-level authorization** (ADR 0035 provisional): typed `ResourceAuthorizer`
      (BOLA) via `register_dyn`, no SpEL; closes LLD-06's open row.

> **ADR renumbering 2026-12-25 (again):** ADR-0028/0029 are the cache boundary/macros,
> ADR-0030 is secret management and ADR-0031 is messaging broker adapters, so the
> provisional numbers for the security backlog above are now 0032–0035 (see
> `docs/plans/security-enhancement-issue-7.md`).

---

## 6. Conventions & constraints (do not regress)

1. **Macro path contract:** crates using `#[component]`/`#[config]`/`#[main]` only need
   to depend on `rust-boot-core` (or the `rust-boot-framework` umbrella) directly. Macro-generated
   `linkme` distributed slice references are redirected via
   `#[linkme(crate = ::rust_boot_core::__private::linkme)]`.
2. **Generated code** carries its own `#[allow(non_snake_case)]` /
   `#[allow(non_upper_case_globals)]`; never leak lints into user builds.
3. **Store keying** must use the concrete inner `TypeId` (`&*instance`), never the
   `Arc<dyn Any>` wrapper. Keep the regression test.
4. **Startup validation is mandatory** (ADR-0014): cross-crate missing/cycle/duplicate
   problems cannot be `compile_error!` because `linkme` assembles at link time.
5. **Core stays HTTP-free** (ADR-0016): `HeaderMap` impls live in `web`/`http-client`.
6. **Compile-time chooses code, runtime supplies values** (ADR-0001): never add runtime
   code re-selection.
7. **Config structs are components**: identified by `TypeId`, built before regular
   components, injectable as `Arc<T>`; a config struct and a component sharing a
   `TypeId` is an error. Exception (ADR-0023): web hardening
   (`security.headers` / `security.cors`) is read directly from the merged
   `Config` by `harden_router`, because a `linkme` descriptor can be dropped
   from a downstream binary; do not "fix" it back to `#[config]`.
8. **Secrets**: `SecretString`, redacted `Debug`, no serialization; never log config or
   request context wholesale. With `rust-boot-secrets` (ADR-0030), secret values never
   enter `Config`/Figment and `rust-boot-core` never depends on `secret-vault`; config
   carries `SecretRef` locators only and values are read through `SecretManager`.
9. **Tests use explicit config**: prefer `rust_boot_test::TestApp::new()` (isolated by
   construction) or `Config::builder().no_files().no_process_env().no_process_args()`.
10. **Entry points return a status; they never call `std::process::exit`**
    (2026-12-12). `exit` skips every destructor, including the tokio runtime's — and
    dropping the runtime is what cancels outstanding tasks and drops their captured
    state, which under ADR-0015 is where a transaction guard's rollback lives. Same
    reason applies to app `main`s holding drop-based resources (e.g.
    `ObservabilityGuard`, whose `Drop` force-flushes spans). Emit
    `std::process::ExitCode::FAILURE` (still status 1, so supervision is unchanged).
    Locked by `rust-boot-macros/tests/main_exit.rs`; restoring `process::exit` makes
    the test binary itself die rather than report, which is the point.

---

## 7. Verification commands

```sh
# from repo root — the whole gate (what CI runs; --quick skips matrix/docs/MSRV)
./ci.sh
./ci.sh --quick
./ci.sh --live          # also boots web-demo and curls the smoke routes

# individually
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --no-deps --workspace --document-private-items   # RUSTDOCFLAGS=-D warnings
rustup run 1.99 cargo check --workspace --all-targets      # MSRV job

# end-to-end samples (Ctrl-C to shut down; expect exit 0)
cargo run -p hello-world
cargo run -p web-demo   # axum server on 127.0.0.1:3000

# exit-status contract (2026-12-12): success ⇒ 0, startup failure ⇒ 1, and the
# failure path must return a status rather than call process::exit — i.e. the
# runtime still drops and pending task destructors still run.
cargo run -p hello-world; echo $?            # → 0
cargo test -p rust-boot-macros --test main_exit   # → the Drop-order lock

# curl against web-demo:
#   curl localhost:3000/hello/world
#   curl -X POST localhost:3000/hello -d '{"name":"x"}' -H 'content-type: application/json'
#   curl localhost:3000/hello/missing   # 404 application/problem+json
#   curl localhost:3000/orders/nope     # 400 application/problem+json (ProblemLayer)
```

Current expected state: `./ci.sh --live` is green end to end — 12 gates, 40 feature
combinations checked standalone, the data-starter exclusion negative check, packaging
metadata, rustdoc, MSRV **1.99 verified**, and the live demo smoke. Workspace tests:
**521** default-feature tests (2027-01-01; `rust-boot-messaging --all-features` adds the
72-test broker suite — includes the session/CSRF, web-hardening, audit, request-deadline,
named-client, cache, secret-management and sample secret-wiring suites). Libraries *and* test targets are
clippy-clean under `-D warnings` (the old `new_without_default` noise in
`rust-boot-macros` fakes was silenced with a stated reason, not tolerated).

---

## 8. Immediate next actions (short list)

1. **Messaging broker adapters (issue #29) — implemented behind Cargo features
   (2026-12-25):** ADR-0031, HLD-06, LLD-12 and cross-doc updates are written; the
   shared contract and adapters are implemented in `rust-boot-messaging`
   (`--all-features` compiles; 72 unit tests pass; Kafka, RabbitMQ, AMQP 1.0/ActiveMQ
   and Pulsar real-broker integration tests verified with Docker under
   `RUST_BOOT_MESSAGING_IT=1`). Remaining: IBM MQ integration test, IBM MQ topic
   destinations, and docs.rs/CI verification. See
   `rust-boot-messaging-implementation-plan.md`.
2. ~~increments 6a, 7, 8, 9, 10, 11, 12, 13~~ — all shipped (data guard +
   starters; `BootHttpClient`; observability; security bearer primitives;
   actuator endpoints; autoconfigure machinery + `BootHttpClient` default module
   + data-feature mutual exclusion + config-driven propagator; messaging carrier
   binding + loopback dummy + the `rust-boot-test` slice/mock harness; and release
   polish — `ProblemLayer`, tested demo, `ci.sh` + Actions, licenses/metadata,
   verified MSRV, ADR index).
3. Candidate next full increments:
   - **Increment 18 — request deadlines & named HTTP clients** (ADR-0025/0026,
     shipped 2026-12-23; checklist in §5): inbound
     `server.request-timeout-ms` → 504 `problem+json`, the configurable reqwest
     transport attribute set, and `http-client.clients.<name>.*` behind the
     `HttpClients` registry.
   - **6b — the macro pass** (`#[transactional]` body rewrite,
   `#[sea_repository]`/`#[finders]` sugar, the Diesel boundary design pass, plus
     the deferred `@DataJpaTest` in-memory-DB helpers in `rust-boot-test` — the
     harness deliberately carries no data dependency).
   Remaining **13 stragglers**, all recorded rather than hidden:
   `#[rust_boot_framework::main]` still cannot take `register`/`register_dyn` (web-demo
   uses `run_with`; a `#[main(builder = …)]` form or an `App` type is the fix);
   no `catch_unwind` panic safety net (`ProblemLayer` normalizes responses that
   come back, not ones that never arrive); per-starter guide docs; and the
   `experimental-transactional` feature currently gates nothing (ADR-0018 note).
   Historical corrections retained: inc 9 shipped extractors not an `AuthLayer`;
   inc 10 renamed `/beans → /components` and left actuator authn/z as an app
   decision; inc 11 added the link-anchor requirement (LLD-02 §2.4); inc 12's
   "dummy" messaging crate ships the *contract* only — a broker remains ADR-gated,
   and slicing is a runtime `TypeId` prune, not compile-time macro generation;
   inc 13 found that a green `cargo test --workspace` can still hide a member that
   does not build standalone (feature unification), which is why the matrix checks
   each crate in isolation.
4. **Closed post-13 (2026-12-12):** `design-and-code-analysis.md` §4.3 / Priority-1
   item 2 — `#[rust_boot_framework::main]` destructor bypass (now `ExitCode` + explicit runtime
   drop; also fixed in `web-demo`, where it was silently skipping the OTLP
   force-flush). §4.3's P0.2 sibling (raw `eprintln!` in core) was verified already
   resolved. New constraint recorded in §6 #10.
5. **Config-model gaps to close in one dedicated pass** (measured on the real
   binary, 2026-12-12; strictness landed same day, aliases next):
   - env/CLI cannot address a **kebab-case prefix** — `RUST_BOOT_HTTP_CLIENT__*` lands
     in a sibling `http_client` tree and is **silently ignored** (still open);
   - an env leaf whose file/code spelling is kebab **crashes startup** with serde's
     `duplicate field` (`RUST_BOOT_OBSERVABILITY__SERVICE_NAME` vs `service-name`;
     still open — happens with both keys *known*, so strictness cannot catch it);
   - **nested serde types get no relaxed-binding aliases** — `allowed_hosts:` in
     `application.yml` used to bind to nothing; since 2026-12-12 it **fails startup
     naming `allowed-hosts`** (strictness). Binding the snake form needs the two
     hand aliases (`allowed_hosts`, `max_length`) — next step;
   - unknown/misspelled keys are **silently dropped** in *non-strict* `#[config]`
     sections (kept deliberately as the lenient default); framework-owned schemas
     now reject them at startup (`strict`);
   - invalid UTF-8 in a `RUST_BOOT_*` var **panics** in `std::env::vars()` instead of
     returning a `ConfigError` (still open);
   - `application.yaml` is not read (only `application.yml`); adding `.yaml` was
     reverted on request, so it must be decided, not assumed.
   Root cause of the first four is the same: there is **no single key normalizer** —
   env normalizes case only, `#[config]` adds aliases per struct, and nested types use
   whatever their own serde attributes say. The chosen direction (2026-12-12) is
   **additive**: keep/restore tolerance (macro aliases + hand aliases for the two
   nested framework fields) and keep `strict` loudness; canonical folding was
   rejected because third-party schemas (kebab-canonical crates) are not ours to
   redefine. Remaining open: camelCase (analysis §4.4), same-source twin-spelling
   collisions (`duplicate field` above), and env reach for kebab prefixes.
6. **Still owed on that analysis doc:** it describes Increment 4 (40 tests; now
   260+), and only §4.3 plus P0.2/P1.2/P1.3/3.2/3.3 have been status-checked against
   current code. §4.1 (clippy counts), §4.4 (camelCase relaxed binding), §3.1
   (release/LTO + wasm exposure) and §5's roadmap advice are **unaudited** — a
   dedicated re-verification pass, not part of any feature increment.
7. **DONE (2026-12-18) — config-driven log format** (ADR-0021, LLD-08 §6):
   `observability.log-format` (`full|compact|pretty|json|pattern`) and
   `observability.log-pattern` (log4j subset: `%d`, `%-5p`, `%t`, `%m`, `%n`,
   `%s`, `%X{field}`) bound by `ObservabilityConfig`, implemented as a
   parse-once `FormatEvent` in `rust-boot-observability/src/format.rs`; unknown
   token = startup error. The example binaries now bind `observability.*` from
   `application.yml` before `init`. Tests: parser units, scoped-subscriber
   render, strict-config binding.
8. **Security track (issue #7):** Phase 1 shipped (sessions/CSRF ADR-0022, web
   hardening ADR-0023, audit ADR-0024). Next is Phase 2 OIDC (ADR 0032 provisional;
   0028/0029 are cache, 0030 is secrets); run the
   full `./ci.sh` before merging. Ledger + ADR map:
   `docs/plans/security-enhancement-issue-7.md`.
9. **DONE (2026-12-23) — caching starter (issue #6)** (ADR-0028, ADR-0029,
   LLD-10): `rust-boot-cache` boundary (`Cache`/`CacheManager`/`CacheExt`) with
   simple (default), Moka, Redis and Valkey providers selected by `cache.type`
   plus Cargo provider features; the cache autoconfigure module backs off on an
   app-registered `dyn CacheManager`; body-rewrite `#[cacheable]`,
   `#[cache_put]` and `#[cache_evict]` macros (explicit `manager`, key
   expression, `ttl_secs`, `all_entries`); sample-rust-boot caches item reads
   and invalidates on writes. Declarative `#[caching]`, metrics and an actuator
   `/caches` endpoint remain follow-ups.
10. **DONE (2026-12-25) — secret manager support (issue #4)** (ADR-0030, HLD-05,
   LLD-11): `rust-boot-secrets` boundaries (`SecretManager`, `SecretRef`,
   `SecretVaultManager`, `InMemorySecretManager`), `secret-vault = 3.4.0`
   adapter with env/files base sources plus optional AWS/GCP/Azure/Vault and AEAD
   memory encryption features, `rust-boot-autoconfigure::secrets` (order 50,
   back-off on app manager), and `SecretVaultLifecycle`. Workspace MSRV moved to
   1.99. `#[secret_ref]` resolved config fields, binary secret values, KMS
   envelope encryption and actuator secret endpoints remain deferred.
