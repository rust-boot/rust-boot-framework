# LLD — rust-boot-core

**Purpose:** Specify the concrete Rust types that realize the application/context model, the compile-time component registry, the lifecycle, and the request-context/propagation model. This is the foundation every other crate compiles against, so the types here are *canonical* — every later LLD references them verbatim.

**Feeds from:** HLD-01 §1–5, HLD-02 (context, DI, config, lifecycle), HLD-04 (context model), ADR-0001/0003/0006/0007/0008/0009/0013.

**Feeds into:** `lld/02` (autoconfigure consumes the registry slices + config), `lld/03` (web extracts/injects via `RequestContext` + `AppContext`), `lld/04` (data), `lld/05` (actuator reads the descriptor slice), `lld/07`/`lld/08` (propagation + observability).

---

## 1. `AppContext` — the runtime context (thin, per ADR-0001)

The runtime half of the split context. It *owns* resolved instances and merged config; it does **not** re-decide wiring. Write-once, read-only after build (ADR-0008).

```rust
// rust-boot-core/src/app.rs

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;

pub type SingletonKey  = (TypeId, &'static str);                 // (type, name); name defaults to type name
pub type SingletonStore = HashMap<SingletonKey, Arc<dyn Any + Send + Sync>>;

pub struct AppContext {
    singletons: SingletonStore,                                  // ADR-0008: internal-only, write-once
    config: figment::Figment,                                    // merged property sources (lld/02 §3)
    features: FeatureSet,                                        // compiled-in starters (cfg snapshot)
    lifecycle: Vec<LifecycleEntry>,                              // constructed hooks, dependency order
    components: &'static [ComponentDescriptor],                  // linkme slice snapshot, sorted by name
}

pub struct LifecycleEntry {
    pub name: &'static str,
    pub hooks: Arc<dyn Lifecycle>,
}

impl AppContext {
    /// Internal-only typed access (ADR-0008 §Decision.4). Panics indicate an
    /// internal bug (post-validation), never a user error.
    pub(crate) fn get<T: Any + Send + Sync>(&self, name: &'static str) -> Arc<T> {
        self.singletons
            .get(&(TypeId::of::<T>(), name))
            .expect("singleton missing — violates compile-time graph validation")
            .clone()
            .downcast::<T>()
            .expect("singleton type mismatch — internal bug")
    }

    /// Typed config binding from the merged `Figment` (public, safe).
    pub fn config<T: serde::de::DeserializeOwned>(&self) -> Result<T, ConfigError>;

    /// Typed config under a `prefix` (relaxed-binding canonicalizer applied first).
    pub fn config_prefix<T: serde::de::DeserializeOwned>(&self, prefix: &str) -> Result<T, ConfigError>;

    pub fn features(&self) -> FeatureSet;

    /// Introspection for the actuator: the descriptor slice, NOT the instance map (ADR-0008).
    pub fn components(&self) -> &'static [ComponentDescriptor];

    // builder / bootstrap
    pub fn builder() -> ContextBuilder;
}

pub struct ContextBuilder {
    feature_set: FeatureSet,
    profile: Option<String>,
    explicit: Vec<ExplicitComponent>,        // escape hatch: manual register (analysis 03 §1.B)
}

impl ContextBuilder {
    pub fn feature_set(mut self, fs: FeatureSet) -> Self;
    pub fn profile(mut self, p: impl Into<String>) -> Self;
    pub fn register<T: Any + Send + Sync>(mut self, name: &'static str, v: Arc<T>) -> Self;
    /// 1. load/merge config (figment) → 2. validate + topo-sort graph → 3. construct
    /// singletons → 4. snapshot descriptor slice. Falls back to the builder path.
    pub fn assemble(self) -> Result<AppContext, BootError>;
}

#[derive(Clone, Copy, Debug)]
pub struct FeatureSet {
    pub web: bool,
    pub http_client: bool,
    pub security: bool,
    pub observability: bool,
    pub data_seaorm: bool,
    pub data_sqlx: bool,
    pub data_diesel: bool,
    pub actuator: bool,
    pub messaging: bool,
}

impl FeatureSet {
    /// Populated purely from `cfg!` — compile-time chooses *which code exists* (ADR-0001).
    pub const fn current() -> Self {
        Self {
            web: cfg!(feature = "web"),
            http_client: cfg!(feature = "http-client"),
            security: cfg!(feature = "security"),
            observability: cfg!(feature = "observability"),
            data_seaorm: cfg!(feature = "data-seaorm"),
            data_sqlx: cfg!(feature = "data-sqlx"),
            data_diesel: cfg!(feature = "data-diesel"),
            actuator: cfg!(feature = "actuator"),
            messaging: cfg!(feature = "messaging"),
        }
    }
}
```

### `#[rust_boot_framework::main]` bootstrap expansion

> **Reconciled 2026-12-12.** The sketch below originally showed
> `fn main() -> Result<(), BootError>`, a `FeatureSet` argument, and `assemble()`.
> None of those exist: `BootError` is `ContextError`, `FeatureSet` was dropped
> (`#[cfg]` is the mechanism, LLD-02 §2.2), the method is `build()`, and the user's
> async fn must return `()` (the wrapper owns the status). The generated wrapper
> returns `std::process::ExitCode` — see §1.2 for why that specific choice is a
> correctness matter, not a style preference.

```rust
#[rust_boot_framework::main]
async fn main() {
    // `ctx: Arc<AppContext>` is in scope; body runs after start, before stop
}

// — expands to —
fn main() -> std::process::ExitCode {
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => { eprintln!("rust-boot: failed to build tokio runtime: {e}");
                    return std::process::ExitCode::FAILURE; }
    };
    let result = rt.block_on(rust_boot_core::run(|ctx| async move { /* user body */ }));
    drop(rt);                                  // joins workers, drops pending tasks
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => { eprintln!("rust-boot: {e}"); std::process::ExitCode::FAILURE }
    }
}
```

`run` is the whole pipeline: build the graph (config load → autoconfigure
evaluation → exclusions → validate → construct), `start()` hooks in dependency order,
race the body against `ctrl_c()`, then `stop()` in reverse order
(`core/src/app.rs`). A startup failure returns `Err` from `run`, so `stop()` has
already unwound whatever started — the wrapper's job is only status reporting.

### 1.2 Exit status, not `process::exit` (correctness, not style)

The wrapper must **return** a status rather than call `std::process::exit`, because
`exit` skips every destructor in the process — including the runtime's. Dropping the
runtime is what joins the worker threads and drops still-pending task futures, and
under ADR-0015 a transaction guard's **rollback lives in `Drop`** (the guard must
never `await`, ADR-0009). So an abandoned task holding an open transaction loses its
rollback. `ExitCode::FAILURE` is still status 1, keeping the systemd/K8s/CI contract
identical.

Same rule applies to app code holding drop-based resources: an entry point that owns
e.g. `ObservabilityGuard` (whose `Drop` force-flushes the tracer provider) must return
rather than exit, or the spans explaining the failure are discarded with it
(`examples/web-demo/src/main.rs` follows this shape).

Locked by `rust-boot-macros/tests/main_exit.rs`, which asserts both the status and
that a parked task's `Drop` actually ran; restoring `process::exit` makes the test
*binary* die, which is the clearest proof of the hijack.

### 1.1 The shipped builder surface (reconciled 2026-11-28, increments 6a–12)

§1's sketch predates three revisions: `SingletonKey` lost its name half (the
TypeId-only amendment, ADR-0008), `FeatureSet` was dropped as a runtime value
(`#[cfg]` is the mechanism, LLD-02 §2.2), and `assemble()` is called `build()`.
What actually ships on `ContextBuilder`:

```rust
// rust-boot-core/src/registry.rs  (all methods consume self; `add`/`add_dyn` are
// the in-place forms autoconfigure modules use)
AppContext::builder()
    .config(Config)                 // else Config::load() inside build()
    .register::<T>(Arc<T>)          // concrete runtime leaf (a pool)
    .register_dyn::<dyn Tr + Send + Sync>(Arc<..>)   // ADR-0019 seam
    .add::<T>(Arc<T>) / .add_dyn::<T>(..)            // &mut forms (modules)
    // ---- increment 12: graph exclusion / override ----
    .exclude::<T>()                 // drop T whoever supplies it
    .exclude_type(Dependency) / .exclude_id(TypeId, &'static str)
    .replace::<T>(Arc<T>)           // @MockBean: exclude + override-exempt leaf
    .replace_dyn::<dyn Tr + Send + Sync>(..)
    .known_types() -> Vec<TypeId>   // framework-internal (autoconfigure conditions)
    .build() -> Result<AppContext, ContextError>
```

Order of operations inside `build()`: config load → **autoconfigure evaluation**
(LLD-02 §2.2) → **exclusion filter** → the *same* duplicate/missing/cycle
validation → topological construction → lifecycle snapshot. Exclusion therefore
runs *after* modules (a module may register a default the app then prunes: the
exclusion is the last word) and *before* validation, so a pruned graph is still a
fully validated graph — there is no second container and no unchecked path.

`Exclusion` is a private `{ type_id, type_name: &'static str }` record rather
than a `Dependency`: a slicing harness discovers ids at runtime, where a
non-capturing `fn() -> &'static str` cannot be constructed. Both entry points
(`exclude_type` for compile-time, `exclude_id` for runtime) converge on it.

Config gained `ConfigBuilder::no_files()` for the same reason the harness exists:
`application.{toml,yml}` was *always* merged from `dir` (default cwd), so a test
that only disabled env/args was isolated by luck, not by construction.

---

## 2. Component registry — distributed slices + descriptors

`linkme` distributed slices are declared in `rust-boot-core` (ADR-0007). **Protocol-agnostic** slices live here; the `CONTROLLERS` slice lives in `rust-boot-web` because its descriptor references `axum::Router` (see §2.4).

```rust
// rust-boot-core/src/registry.rs

#[linkme::distributed_slice] pub static COMPONENTS: [ComponentDescriptor];
#[linkme::distributed_slice] pub static CONFIG_PROVIDERS: [ConfigProviderDescriptor];
#[linkme::distributed_slice] pub static AUTOCONFIGURE_MODULES: [AutoConfigureModuleDescriptor];
#[linkme::distributed_slice] pub static HEALTH_INDICATORS: [HealthIndicatorDescriptor];
```

### 2.1 `ComponentDescriptor` and the `#[component]` expansion

```rust
pub type BuildFn = fn(&AppContext) -> Box<dyn Any + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentScope {
    Singleton,                    // the only registry scope (ADR-0003); prototype = explicit factory
}

pub struct ComponentDescriptor {
    pub name: &'static str,                  // component name; default = type name (future @Qualifier)
    pub type_name: &'static str,             // std::any::type_name::<T>()
    pub deps: &'static [&'static str],       // dependency component names, **sorted** for determinism
    pub features: &'static [&'static str],   // cfg feature gates required to be compiled in
    pub build: BuildFn,                      // erased constructor (fetches deps via ctx.get)
    pub scope: ComponentScope,
}

impl ComponentDescriptor {
    pub const fn new(
        name: &'static str,
        type_name: &'static str,
        deps: &'static [&'static str],
        features: &'static [&'static str],
        build: BuildFn,
        scope: ComponentScope,
    ) -> Self { Self { name, type_name, deps, features, build, scope } }
}
```

Codegen expansion — the proc macro emits **two** functions (typed + erased) and one slice element:

```rust
// input:
#[component]
struct OrderService { repo: Arc<UserRepo>, pool: Arc<Pool> }

// — expansion —
// (1) typed constructor — rustc checks every dependency type at compile time
fn __order_service_new(repo: Arc<UserRepo>, pool: Arc<Pool>) -> OrderService {
    OrderService { repo, pool }
}

// (2) erased constructor — invoked by the runtime topo-sorted assembly
fn __order_service_build(ctx: &AppContext) -> Box<dyn Any + Send + Sync> {
    let repo = ctx.get::<UserRepo>();
    let pool = ctx.get::<Pool>();
    Box::new(__order_service_new(repo, pool))
}

// (3) descriptor — collected by the linker into COMPONENTS
#[linkme::distributed_slice(rust_boot_core::registry::COMPONENTS)]
static __ORDER_SERVICE: ComponentDescriptor = ComponentDescriptor::new(
    type_name::<OrderService>(),                 // diagnostics only
    type_id::<OrderService>(),                   // lookup key
    &[type_id::<UserRepo>(), type_id::<Pool>()], // deps by TypeId
    &["data"],                                   // feature gates
    __order_service_build,
    ComponentScope::Singleton,
);
```

> **MSRV note:** `type_name::<T>()` is const-stable (Rust 1.66+). If the workspace MSRV is lower, the macro falls back to `concat!(module_path!(), "::", stringify!(T))`.

### 2.2 Compile-time graph validation contract

Two genuinely distinct surfaces, stated precisely (this is the honest boundary of ADR-0003's "build error"):

| Surface | Enforced by | When | Failure |
|---|---|---|---|
| **Type-level** (per-crate) | rustc | `cargo build` | missing *type*, non-`Send + Sync + 'static` dep, wrong constructor arg → rustc error naming the type |
| **Graph-level** (cross-crate) | generated `validate_and_order` | `AppContext::assemble()`, before any construction/I/O/hook | missing bean / cycle / duplicate / disabled-feature → named `GraphError` |

```rust
#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    #[error("missing dependency: component `{component}` requires `{dep}`, which is not registered")]
    Missing { component: &'static str, dep: &'static str },
    #[error("dependency cycle: {0:?}")]
    Cycle(Vec<&'static str>),
    #[error("duplicate component: `{0}` registered more than once")]
    Duplicate(&'static str),
    #[error("component `{component}` requires disabled feature(s): {missing:?}")]
    FeatureGate { component: &'static str, missing: Vec<&'static str> },
}

/// Deterministic, named validation + topological order. Run exactly once at assemble().
pub fn validate_and_order(
    components: &'static [ComponentDescriptor],
) -> Result<Vec<&'static ComponentDescriptor>, GraphError> {
    // 1. snapshot slice; 2. sort by (name) → deterministic wiring order (ADR-0007);
    // 3. reject duplicate names; 4. topo-sort over deps (reject cycles, emit the cycle path);
    // 5. reject deps not present; 6. reject feature-gated-but-not-compiled-in.
    // (bodies elided — LLD specifies the contract, not the algorithm)
}
```

The **recommended cycle fix** is restructuring (analysis 03 §2.C); the escape hatch is an explicit `Arc<OnceLock<T>>` late-binding documented, not encouraged.

---

## 3. Lifecycle & graceful shutdown

```rust
// rust-boot-core/src/lifecycle.rs

#[async_trait::async_trait]
pub trait Lifecycle: Send + Sync + 'static {
    /// Invoked after all components are constructed, in dependency (topo) order.
    async fn start(&self) -> Result<(), BootError> { Ok(()) }
    /// Invoked at shutdown, in reverse dependency order.
    async fn stop(&self) -> Result<(), BootError> { Ok(()) }
}
```

| Spring | rust-boot |
|---|---|
| `@PostConstruct` / `InitializingBean` | `Lifecycle::start()` (async, topo order) |
| `@PreDestroy` / `DisposableBean` | `Lifecycle::stop()` (async, reverse order) |
| `SmartLifecycle` phase/order | graph dependency order (no separate phase int) |
| implicit `Drop` | Rust `Drop` — synchronous last-resort only (documented infallible) |

Graceful shutdown sequence (HLD-02 §5.2): `tokio::signal` (ctrl-c/SIGTERM) → stop accepting → drain in-flight (bounded timeout) → `stop()` reverse order → drop singletons (`Drop` safety net runs for any remaining `Arc`).

```rust
impl AppContext {
    pub async fn start(&self) -> Result<(), BootError>;   // topo order
    pub async fn stop(&self) -> Result<(), BootError>;    // reverse order
    pub fn install_shutdown_handler(self: Arc<Self>);     // tokio::signal → drain → stop
}
```

---

## 4. Request context & propagation

`RequestContext` is **request-scoped runtime data** (ADR-0006), not part of the compile-time registry — ADR-0001's boundary guard applies here: this must not regrow into a runtime container.

### 4.1 Canonical context types (protocol-independent; no `http`/`axum` dep)

```rust
// rust-boot-core/src/context/mod.rs

use secrecy::SecretString;   // ADR-0013

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ContextId(pub uuid::Uuid);                 // unique per operation

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct CorrelationId(pub String);                 // length-capped by config (ADR-0012)

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TraceId(pub [u8; 16]);                     // W3C trace id, lowercase-hex Display

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SpanId(pub [u8; 8]);                       // W3C span id, lowercase-hex Display

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ContextKey(&'static str);
impl ContextKey {
    pub const TENANT_ID: ContextKey = ContextKey("tenant_id");
    pub const USER_ID:   ContextKey = ContextKey("user_id");
    pub const OPERATION: ContextKey = ContextKey("operation");
    pub const fn new(k: &'static str) -> Self { ContextKey(k) }
}

#[derive(Clone, Debug, Default)]
pub struct ContextAttributes { inner: HashMap<ContextKey, String> }
impl ContextAttributes {
    pub fn get(&self, key: ContextKey) -> Option<&str>;
    pub fn insert(&mut self, key: ContextKey, value: impl Into<String>) -> Option<String>;
}

#[derive(Clone, Debug)]
pub struct ContextMetadata {
    pub correlation_id: CorrelationId,
    pub trace_id: Option<TraceId>,     // from the active OTel trace, never a parallel store (ADR-0006 §5)
    pub span_id: Option<SpanId>,
}

#[derive(Debug, Default)]
pub struct SecurityContext {                       // !Clone, !Serialize, !PartialEq (ADR-0013)
    pub authorization: Option<SecretString>,       // credentials typed & separate — never in attributes
}

pub struct RequestContext {                        // !Clone (SecurityContext is !Clone)
    pub id: ContextId,
    pub metadata: ContextMetadata,
    pub attributes: ContextAttributes,
    pub security: SecurityContext,
}
// RequestContext is Send + Sync + 'static; shared behind Arc<RequestContext>.
```

`SecretString` (ADR-0013): `secrecy::SecretString` — redacted `Debug`/`Display` (`[REDACTED]`), zeroizes on drop, value exposed only via `ExposeSecret`, and deliberately `!Clone`. `SecurityContext` therefore derives nothing except `Debug` (whose output is redacted via `SecretString`'s own impl).

### 4.2 Task-local access + `BootTask` (ADR-0009)

```rust
// rust-boot-core/src/context/current.rs

tokio::task_local! {
    pub(crate) static CURRENT_CONTEXT: Arc<RequestContext>;
}

/// Returns None outside a scope; never panics (ADR-0009 §Decision.1).
pub fn current_context() -> Option<Arc<RequestContext>> {
    CURRENT_CONTEXT.try_with(Arc::clone).ok()
}

/// Enter a context scope for a future. `Arc<RequestContext>` is 'static + Send + Sync, so sound.
pub async fn with_context<F, Fut>(ctx: Arc<RequestContext>, f: F) -> Fut::Output
where
    F: FnOnce() -> Fut,
    Fut: Future,
{
    CURRENT_CONTEXT.scope(ctx, f()).await
}

/// The sanctioned child-task propagation primitive (ADR-0009 §Decision.1).
/// Captures current_context() + tracing::Span::current(); re-enters both in the child.
pub struct BootTask;
impl BootTask {
    pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let ctx = current_context();
        let parent_span = tracing::Span::current();
        tokio::spawn(async move {
            let fut = future.instrument(parent_span);
            match ctx {
                Some(c) => CURRENT_CONTEXT.scope(c, fut).await,
                None => fut.await,
            }
        })
    }
}
```

`BootTask` propagates **context + metadata only** (ADR-0009): it does not and cannot carry transaction state (a transaction is `!Clone`, single-`&mut`, not movable across tasks).

### 4.3 `ContextPropagator` / `ContextCarrier` contracts

```rust
// rust-boot-core/src/context/propagate.rs

pub trait ContextCarrier {
    fn get(&self, key: &str) -> Option<&str>;
    fn set(&mut self, key: &str, value: &str);
}

pub trait ContextPropagator: Send + Sync + 'static {
    type Error: std::error::Error + Send + Sync + 'static;

    /// Write approved context into a carrier (outbound). Sync; never writes secrets.
    fn inject(&self, ctx: &RequestContext, carrier: &mut dyn ContextCarrier);
    /// Build a RequestContext from a carrier (inbound). Sync; correlation source + caps applied.
    fn extract(&self, carrier: &dyn ContextCarrier) -> Result<RequestContext, Self::Error>;
}
```

- `ContextPropagator`/`ContextCarrier` are **sync** — header/message metadata parsing needs no `.await`. (Marked **proposed**; an `async_trait` variant is the alternative if a future Kafka carrier must await a token exchange.)
- Core provides the contract only; concrete `HttpContextPropagator` lives in `rust-boot-web`/`rust-boot-http-client` (inbound/outbound), and the `http::HeaderMap` `ContextCarrier` impl is resolved in `lld/07`.

---

## 5. Config provider descriptors (`#[config]`)

```rust
// rust-boot-core/src/config.rs (implemented)

pub struct ConfigComponentDescriptor {
    pub name: &'static str,                   // injectable name, defaults to the struct ident
    pub prefix: &'static str,                 // serde prefix, e.g. "db"; "" = root
    pub make: fn(&Config) -> Result<Arc<dyn Any + Send + Sync>, ConfigError>,
}
```

Descriptors live in the `CONFIG_COMPONENTS` `linkme` slice. `AppContext::assemble`
builds them **before** regular components, so config structs are graph leaves and can
be injected as `Arc<DbConfig>` (LLD-02 §3.4). Duplicate config names, and collisions
with `#[component]` names, are startup errors (ADR-0008/0014). Per-module `features`
gating is deferred to the autoconfigure increment (LLD-02 §2), where the `#[cfg]`-gated
module itself decides whether the descriptor exists.

`Config` also exposes `dir()` — the directory its file sources were loaded from
(`.` by default) — so framework code can resolve relative *paths in config
values* (for example TLS certificate files, ADR-0027) beside `application.yml`
rather than against the process cwd.

The `#[config]` macro expansion (implemented in `rust-boot-macros`):

```rust
#[config(prefix = "db")]
#[derive(serde::Deserialize)]
#[serde(default)]
struct DbConfig { pub url: String, pub max_connections: u32 }

// → registers a ConfigComponentDescriptor whose make fn is:
fn _rust_boot_config_make_DbConfig(
    cfg: &rust_boot_core::Config,
) -> Result<Arc<dyn Any + Send + Sync>, ConfigError> {
    let value: DbConfig = cfg.extract_prefix("db")?;
    Ok(Arc::new(value))
}
```

Macro rules (v0.1):

- struct with named fields, no generics; the user must derive `serde::Deserialize`
  (defaults come from `#[serde(default)]` / `Default`);
- `#[config]` / `#[config(prefix = "db")]` / `#[config(name = "…")]`;
- kebab-case `#[serde(alias = "…")]` is added to fields containing `_`, so
  `max_connections` and `max-connections` both bind;
- using crates need direct `rust-boot-core` + `linkme` dependencies (ADR-0007).

---

## 6. Proposed / open decisions

- **`Lifecycle` as one trait vs. split `Startable`/`Stoppable`** — **proposed** single trait with default no-op methods (fewer types; HLD-02 open Q5). Rationale: most components need neither direction, so defaulting is cheaper than two traits + blanket impls.
- **`ContextPropagator` sync vs. `async_trait`** — **proposed** sync (see §4.3). Rationale: v1 carriers are header/message maps, no awaiting needed; async is trivially addable later without breaking the carrier type.
- **`TraceId`/`SpanId` as `[u8; N]` newtypes in core** — **proposed** (rather than depending on `opentelemetry` in core). Rationale: keeps core protocol/observability-agnostic; `rust-boot-observability` converts OTel types ↔ these.
- **`ContextId` backed by `uuid::Uuid`** — **proposed** (adds the `uuid` dep, already needed for correlation-id fallback per ADR-0012). Rationale: reusing `uuid` avoids a hand-rolled v4/v7 generator.
- **True `compile_error!`-time graph validation** — **open**. linkme assembles the slice at link time, so cross-crate missing/cycle/duplicate is a *named, deterministic pre-construction pass*, not a rustc error (type-level correctness *is* rustc-enforced). Reconciling ADR-0003's "compile error" wording with ADR-0007/0008's linkme reality is the #1 open decision carried into the code phase.
- **`CONTROLLERS` slice location** — **proposed** in `rust-boot-web`, not core (its descriptor references `axum::Router`). Rationale: preserves core's no-HTTP rule; ADR-0007's "controllers" was illustrative ("e.g."), not a mandate that core own axum-typed slices.
