# rust-boot High-Level Design — Core Abstractions

**Purpose:** This document defines the abstractions at the heart of rust-boot: the
application/context model, the compile-time component/DI model, the externalized
configuration model, the starter/feature model, and the lifecycle/hook model. These are
the concepts every other crate depends on, and the ones that most directly realize
ADR-0001 (compile-time auto-configuration) and ADR-0003 (compile-time DI). It specifies
*what* each abstraction is and how they compose — not their final Rust signatures (that is
LLD).

**Feeds into:** `lld/01-rust-boot-core.md` (context, registry, lifecycle),
`lld/02-rust-boot-autoconfigure.md` (conditional configuration, starters), and
`lld/06-mapping-table.md` (Spring concept → rust-boot equivalent).

---

## 1. The application / context model

### 1.1 What "ApplicationContext" means in a compile-time world

Spring's `ApplicationContext` is a *runtime* object: it scans the classpath, instantiates
beans eagerly, and mediates every lookup through a mutable registry. In rust-boot there is
no classpath and no reflection, so the context is **split across two phases**:

| Phase | When | What it holds | Owned by |
|---|---|---|---|
| **Compile-time wiring** | `cargo build` | The *complete* dependency graph: every `#[component]`, its constructor parameter types, scope, and feature-gate — validated (missing bean / cycle = build error). | proc macros + distributed static registry (ADR-0003) |
| **Runtime context** | app startup | The *instances*: resolved singletons (as `Arc`), merged config, feature set, lifecycle hooks — constructed in validated order. | `rust-boot-core`'s `AppContext` |

The runtime context is deliberately **thin** (ADR-0001): it knows *what exists* and
*how it was wired*, but it does not re-decide wiring. The compile phase already produced
concrete constructor calls; the runtime phase merely executes them in the right order and
owns the resulting values.

### 1.2 Bootstrap flow

rust-boot uses a `#[rust_boot_framework::main]`-style entry (the umbrella crate re-exports it) that
expands to the bootstrap sequence. This is Spring's `SpringApplication.run(...)` in macro
form.

```
#[rust_boot_framework::main]                       // user writes only this
async fn main() { ... }                  // body runs after startup, before shutdown

// expands conceptually to:
// 1. FEATURE SELECTION  — the compiled-in FeatureSet (from cfg; ADR-0001)
// 2. CONFIG LOAD         — merge sources into Figment (precedence; §3)
// 3. CONTEXT CONSTRUCTION — execute the compile-time wiring graph in topo order
// 4. STARTUP HOOKS       — Lifecycle::start() in dependency order
// 5. SERVE               — build routers / run background tasks / bind listeners
// 6. <user body>
// 7. GRACEFUL SHUTDOWN   — Lifecycle::stop() in reverse order (signal or body end)
```

Bootstrap sequence diagram:

```mermaid
flowchart LR
    A[FeatureSet from cfg] --> B[Config merge: Figment]
    B --> C[Context construction: topo-sorted wiring]
    C --> D[Lifecycle::start in dependency order]
    D --> E[Serve: routers + tasks bound]
    E --> F[User main body]
    F --> G[Lifecycle::stop reverse order]
```

- The **builder vs. macro** question is answered: the macro is the default DX, but it
  expands into an equivalent explicit builder (`AppContext::builder().config(..).run()`)
  that advanced users and `rust-boot-test` can call directly. This keeps the magic
  optional and testable (see `03-web-data-cross-cutting.md` §6).
- Startup is **fallible and async**: config binding, pool creation, and migrations can all
  fail; the entry returns a `Result` and reports a typed startup error, not a panic.

## 2. The component / DI model

### 2.1 `#[component]` semantics

`#[component]` is a proc-macro attribute on a `struct`/`impl`. It is the Rust analogue of
`@Component`/`@Service`/`@Repository` — collapsing Spring's distinct stereotypes into one
mechanism (role is inferred from the type's dependencies and where it is used, not from a
separate annotation).

| Concern | Spring | rust-boot (`#[component]`) |
|---|---|---|
| Registration | classpath scan + `BeanDefinition` | macro emits a static descriptor into a linker-collected registry |
| Constructor metadata | reflection over constructor | macro generates a typed `build(...)` closure carrying param types |
| Scope | singleton (default) / prototype | `#[component(singleton)]` (default); non-singleton via explicit factory |
| Injection style | constructor (recommended) / field / setter | constructor only (ADR-0003, N9) |
| Naming/qualifier | bean name, `@Qualifier`/`@Primary` | type identity; disambiguation via feature-gates or explicit wrapper types |

### 2.2 Singleton vs. factory/prototype

- **Singleton (default):** the component is constructed once and shared as `Arc<T>`.
  This is the only built-in scope. Mutable shared state is discouraged by convention
  (stateless `&self` services; interior mutability only where genuinely needed).
- **Factory / prototype-equivalent:** for per-use or per-request values, the developer
  declares a factory (`#[component(factory)]` or a plain `fn` returning `T`), and the
  value is produced on demand rather than pre-constructed. There is **no** hidden
  request/session scope — per-request data flows through axum extractors, not the registry.

### 2.3 Constructor injection and compile-time graph validation

Because the macro records constructor parameter types *as types*, wiring is a type-level
computation:

```
#[component] struct OrderService { repo: Arc<UserRepo>, pool: Arc<Pool> }
#[component] struct UserRepo  { db: Db }

// Registry (conceptual): { OrderService -> [UserRepo, Pool], UserRepo -> [Db], ... }
// Resolution: topo-sort; missing/duplicate/cycle ⇒ compile error naming the type
```

- **Missing bean** → build error: `component OrderService requires UserRepo, which is not registered`.
- **Cycle** → build error: `dependency cycle: A → B → A`. Rust ownership cannot express
  cyclic singletons (ADR-0003); the recommended fix is restructuring, with an explicit
  `Arc` late-binding escape hatch documented for the rare legitimate case.
- **Duplicate** → build error (or feature-gated selection): two components resolving the
  same type without a disambiguator is rejected — the compile-time analogue of
  `@ConditionalOnMissingBean` (see §4).

### 2.4 The distributed registration pipeline

Conceptually, registration works via a distributed-slice crate (`inventory` or `linkme` —
the choice is an LLD/ADR follow-up, per ADR-0003's risk note):

```
#[component] struct Foo { ... }
// macro emits, at the crate level:
//   inventory::submit!(ComponentDef { name, build: <generated fn Foo::new(..) -> Arc<Foo>>, deps: [...], features: [...] })

// At link time the linker merges every crate's submitted entries into ONE global slice.
// rust-boot-core reads that slice at startup to drive construction order.
```

The key properties:

- **Zero user boilerplate** — no manual `register` calls (unlike `shaku`/`dilib`).
- **Cross-crate** — downstream crates contribute components that merge into the same graph
  (this answers analysis open question #1 in `02-spring-runtime-mechanisms.md`: plugin
  beans are known after linking because the slice is assembled at link time).
- **Feature-coupled** — a component can be `#[cfg(feature=…)]`-gated so it only registers
  when its starter is enabled (ADR-0001's coupling requirement).

## 3. The configuration model

### 3.1 Externalized config and precedence

rust-boot adopts `figment` as the base config engine (analysis §7, ADR-0001's runtime
half). Property sources merge in a fixed precedence — a compressed, Rust-appropriate
subset of Spring's 17-layer order:

| Precedence (highest → lowest) | Source | Spring analogue |
|---|---|---|
| 1 | CLI args / `--key=value` | command-line args |
| 2 | OS environment variables (`MY_APP_PORT`) | env vars |
| 3 | Profile-specific file outside binary (`application-{profile}.{yml,toml}`) | profile files outside jar |
| 4 | Profile-specific file bundled (`application-{profile}.{yml,toml}`) | profile files inside jar |
| 5 | Base file outside binary (`application.{yml,toml}`) | application file outside jar |
| 6 | Base file bundled (`application.{yml,toml}`) | application file inside jar |
| 7 | Code defaults (`#[config(default)]` / `Default::default`) | `setDefaultProperties` |

- **Formats:** YAML and TOML are first-class (serde-based); JSON optional. HOCON and
  `.properties` are out of scope.
- **Relaxed binding (subset):** a thin canonicalizer unifies kebab/snake/camel/env naming
  (`my-service.url` ≡ `my_service_url` ≡ `MY_SERVICE_URL`) before binding — the signature
  Spring DX that no crate fully provides. The full `myServiceUrl` camel-case unification is
  a stretch goal, not a v1 guarantee.

### 3.2 How config is injected

Configuration is bound to typed structs (`#[config(prefix = "db")]`) and injected as a
`Config` extractor/component — analogous to `@ConfigurationProperties` + `@Value`:

- A `#[config]`-derived struct is deserialized from the merged `Figment` and held in the
  context; services depend on `Arc<DbConfig>` or a `Config<T>` accessor rather than on
  raw string keys.
- Per-key injection (`@Value`-style) is available as a `Config::get("server.port")` typed
  accessor, but structured binding is the encouraged path.

### 3.3 Compile-time flags vs. runtime values

The clean split mandated by ADR-0001:

| Question | Decided by | Mechanism |
|---|---|---|
| *Does this code exist at all?* (is Postgres support compiled in?) | compile time | Cargo features + `#[cfg]` |
| *What values does this code use?* (host, port, pool size) | runtime | merged `Figment` → typed config |

The invariant to preserve: **compile-time chooses *which code* is present; runtime config
supplies *values* to that code.** A value-dependent "condition" (e.g. "only enable X if
`feature.flag=true`") is a runtime check *inside already-compiled code*, not a re-selection
of code — the bounded escape hatch ADR-0001 allows for the runtime registry layer.

## 4. The starter / feature model

### 4.1 How a "starter" maps to a Cargo feature group

A Spring "starter" is a dependency aggregator; a rust-boot "starter" is a **named Cargo
feature on the umbrella crate** that (a) enables optional dependencies and (b) turns on
the corresponding `#[cfg]`-gated wiring modules in `rust-boot-autoconfigure`. One feature
= one coherent, version-tested capability.

| Proposed feature | Enables | Pulls in (crates) | Mirrors Spring starter |
|---|---|---|---|
| `core` (always on) | context, registry, config, lifecycle | `rust-boot-core`, `rust-boot-macros` | `spring-context` |
| `web` | routing, extractors, middleware, error mapping | `rust-boot-web` (+ `axum`, `tower`, `tower-http`) | `spring-boot-starter-web` |
| `data-seaorm` | SeaORM entities, repositories, tx guards | `rust-boot-data`, `rust-boot-data-seaorm` | `spring-boot-starter-data-jpa` |
| `data-sqlx` | raw/typed SQL repositories, sqlx pools | `rust-boot-data`, `rust-boot-data-sqlx` | `spring-boot-starter-jdbc` (approx.) |
| `data-diesel` | Diesel typed query DSL integration | `rust-boot-data`, `rust-boot-data-diesel` | (no direct analogue) |
| `actuator` | health/metrics/info endpoints | `rust-boot-actuator` (+ `metrics`, `axum`) | `spring-boot-starter-actuator` |
| `test` | slice harness, mock seams | `rust-boot-test` (dev-dep) | `spring-boot-starter-test` |
| `experimental-transactional` | the `#[transactional]` macro | `rust-boot-macros` (extra path) | — (ADR-0002, opt-in) |

- **Mutual exclusion:** `data-seaorm`, `data-sqlx`, `data-diesel` are mutually exclusive —
  exactly one may be enabled (enforced by a compile check).
- **Feature discipline:** the list above is the capped public surface for v1; new starters
  require a feature-taxonomy ADR (ADR-0001's risk mitigation).

### 4.2 "Missing bean" semantics

`@ConditionalOnMissingBean` (Spring: "back off if the user already defined a bean") maps
to a **compile-time type check**: the registry knows every registered component type, so a
macro can detect "a component of type `T` is already present in the graph" and skip
emitting its own default — or error if the user's bean conflicts. This is the differentiator
from analysis §8 option C and is specified further in `lld/02-rust-boot-autoconfigure.md`.

## 5. Lifecycle & hooks

### 5.1 Startup / shutdown hooks

Mirrors Spring's `SmartLifecycle`/`@PostConstruct`/`@PreDestroy`, adapted to Rust's lack of
async `Drop`:

| Spring | rust-boot | Notes |
|---|---|---|
| `@PostConstruct` / `InitializingBean` | `Lifecycle::start()` (async) | invoked after construction, in dependency order |
| `@PreDestroy` / `DisposableBean` | `Lifecycle::stop()` (async) | invoked before teardown, in reverse order |
| `SmartLifecycle` phase/ordering | explicit dependency order from the wiring graph | no separate phase int; order = graph order |
| (implicit) `Drop` | Rust `Drop` | last-resort *synchronous* cleanup only — documented as infallible and non-async |

The container drives hooks: it holds the constructed components and calls `start()` on
each in topological order at boot, and `stop()` in reverse order at shutdown. Components
that need ordered async cleanup (DB pools, background tasks, graceful server drain) *must*
implement `Lifecycle`; `Drop` alone is insufficient.

### 5.2 Graceful shutdown

- `tokio::signal` (ctrl-c / SIGTERM) triggers the shutdown path; the entry macro installs
  the handler.
- Shutdown sequence: stop accepting connections → drain in-flight requests (bounded
  timeout) → `Lifecycle::stop()` in reverse order → drop singletons.
- `Drop` semantics for singletons: singletons are `Arc`-owned by the context; when the
  context is dropped, remaining `Arc`s are released and `Drop` runs for any component that
  implemented it — the synchronous safety net behind the async `stop()` hooks.

---

## Open Questions

1. **`inventory` vs `linkme`** (carried from `01-architecture-overview`) — affects how
   components are registered across crates, doc-test behavior, and linker edge cases.
   Decision lands in `lld/01-rust-boot-core.md`.
2. **Singleton ownership rules** — do all singletons live as `Arc<T>` in one context map,
   or does the generated code hold them in a typed struct (faster, no `dyn Any`)? The
   tension is compile-time ergonomics vs. uniform runtime access (needed by actuator's
   "show the graph" endpoint). LLD must pick.
3. **Relaxed-binding scope** — commit to the kebab/snake/env subset now, or invest in
   camel-case unification and a `figment` extension? (analysis §7, open question #5.)
4. **Config injection granularity** — `Arc<DbConfig>` vs. a shared `Config<T>` accessor
   vs. per-field `@Value`-style getters: which is the encouraged default, and do we ship
   all three?
5. **Lifecycle trait shape** — is `Lifecycle` a single `start/stop` trait or split into
   `Startable`/`Stoppable` for components that need only one direction? Affects the
   `#[component]` derive surface.
