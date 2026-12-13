# LLD — rust-boot-actuator

**Purpose:** Specify the operational endpoints — health, info, metrics, env, components — and the health-indicator trait + registration. The actuator is a **thin endpoint layer** over `rust-boot-observability` and the core registry (HLD-03 §5.2).

**Feeds from:** HLD-01 §3 (crate), HLD-03 §5, ADR-0007/0008 (descriptor-slice introspection, not instance downcast), ADR-0013 (env redaction).

**Feeds into:** `lld/01` (reads `COMPONENTS`/`HEALTH_INDICATORS`/`CONFIG_COMPONENTS` slices), `lld/08` (metrics backing), `lld/06` (mapping table).

> **Reconciled 2026-11-28 against the shipped Increment 10**
> (`docs/plans/increment-10-actuator.md`). Three naming/design changes from
> the sketch: **(1) `/beans` → `/components`** — "beans" is JavaBeans
> heritage; the registry's own vocabulary is `#[component]`/
> `ComponentDescriptor` (scope decision 2026-11-28). **(2) endpoints are NOT
> `#[controller]`s** — a standalone `router(Arc<AppContext>)` the app
> explicitly `nest`s; controller-slice registration would force an
> actuator→web dependency and auto-mount for every linker, defeating the
> opt-in. **(3)** the health descriptor's sketch (`build` fn with
> "dependencies resolved at build via a provided accessor") never specified
> *how*; shipped shape: indicators receive `&AppContext` at check time and
> resolve their own dependencies via `ctx.get::<T>()` — no second DI path,
> no instance downcasting of anything.

---

## 1. Endpoint surface

| Endpoint | Spring analogue | rust-boot content | Backed by |
|---|---|---|---|
| `GET /health[?group=liveness\|readiness]` | `health` (liveness/readiness groups) | aggregate over registered indicators; `503` when `Down`/`OutOfService`, `200` otherwise; no indicators ⇒ `UNKNOWN` | `HEALTH_INDICATORS` slice (core) |
| `GET /info` | `info` | app-provided metadata | `ctx.get::<AppInfo>()` concrete leaf; `{}` when absent |
| `GET /metrics` | `metrics` (Prometheus scrape) | Prometheus text (`text/plain; version=0.0.4`) | `observability::prometheus_scrape()`; **503** when no recorder (explicit over empty-200) |
| `GET /env` | `env` | merged config as JSON, **redacted** | `AppContext::config()` + [`env::redact`] |
| `GET /components` | `beans` | **descriptor slices** — never instance downcasts | `component_descriptors()` + `config_component_descriptors()` (ADR-0008) |

Mounting is the feature gate:

```rust
let app = build_root_router(Arc::clone(&ctx))?
    .nest("/actuator", rust_boot_actuator::router(ctx));
```

---

## 2. Health indicator trait + registration (shipped in core)

Health is protocol-agnostic, so the trait and its slice live in
`rust-boot-core/src/health.rs` (LLD §6 proposal accepted); the endpoint
consumes it.

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HealthStatus { Up, Unknown, Down, OutOfService }   // JSON shape = Spring's

impl HealthStatus { fn severity(self) -> u8 { … } }
// aggregation order: Down(3) > OutOfService(2) > Up(1) > Unknown(0) —
// Unknown never masks an Up.

#[derive(Clone, Debug)] pub struct ComponentHealth { pub status, pub details: BTreeMap<String,String> }
#[derive(Clone, Debug, Serialize)] pub struct Health { pub status, pub components: BTreeMap<String, ComponentHealth> }

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HealthGroup { Liveness, Readiness, Both }   // filter, not separate registries

#[async_trait]
pub trait HealthIndicator: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    fn group(&self) -> HealthGroup { HealthGroup::Readiness }
    async fn check(&self, ctx: &AppContext) -> ComponentHealth;   // may use ctx.get::<T>()
}

#[derive(Clone, Copy)]
pub struct HealthIndicatorDescriptor {
    pub name: &'static str,
    pub build: fn() -> Arc<dyn HealthIndicator>,     // const-constructible bundle
}
pub const HEALTH_INDICATORS: …;                       // linkme slice
pub async fn aggregate_health(ctx: &AppContext, group: Option<HealthGroup>) -> Health;
```

Registration is a plain distributed-slice static (a `#[health_indicator]`
macro is deliberately **not** shipped — increment 10 scope call; the
static form is five lines and macro-compatible later):

```rust
#[::rust_boot_core::__private::linkme::distributed_slice(rust_boot_core::HEALTH_INDICATORS)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static DB_HEALTH: &HealthIndicatorDescriptor =
    &HealthIndicatorDescriptor::new("db", || Arc::new(DbHealth));
```

(`__private::linkme` redirect — apps register indicators without a direct
`linkme` dependency, the same contract macro output relies on, ADR-0007.)

Liveness doctrine (web-demo's pair demonstrates it): **liveness probes are
process-only** — a dependency outage must not KILL the pod; **readiness**
probes may hit dependencies (`SELECT 1` through the pool).

---

## 3. `/components` — descriptor-slice introspection (ADR-0008)

Reads both slices — **never** downcasts the instance map. Shipped view
types (the sketch's `BeanView { name, features }` fields died with
TypeId-only DI; the `lifecycle` flag is new and true-by-observation):

```rust
#[derive(Serialize)] pub struct ComponentView {
    type_name: &'static str,
    type_id: String,              // debug form, diagnostics only (unstable across builds)
    deps: Vec<&'static str>,      // includes "dyn Trait + Send + Sync" spellings
    lifecycle: bool,              // registered with #[component(lifecycle)]
}
#[derive(Serialize)] pub struct ConfigView { type_name: &'static str, prefix: &'static str }
```

Builder-time leaves (`ContextBuilder::register`/`register_dyn`, increments
6a/7) are **not** descriptors and therefore do not appear — documented
limitation; surfacing them requires carrying registration metadata into the
store (follow-up, not needed yet).

---

## 4. `/env` — redacted config (ADR-0013)

Shipped in `env.rs`:

- **Key patterns** (lowercase substrings): `password | secret | token |
  authorization | credential | key` — mirroring Spring's
  `keys-to-sanitize` defaults (which are likewise `.*key.*`-style). A
  matching key masks its **entire subtree** (so `{ "token": { "value": … } }`
  cannot smuggle through nesting). Over-masking (`keyboard`) is the
  accepted deny-list bias.
- **URL userinfo scrubbing** on surviving string values: `postgres://admin:
  pw@host/db` → `postgres://***@host/db` — the credential hiding under a
  *benign* key (`url`) is the classic datasource leak.
- Typed `SecretString`s never appear here at all: they are `!Serialize`
  (secrecy's marker gate) and config components serialize their own
  redaction, verified in increment 8.

`/info` (shipped shape): the actuator crate cannot mint app metadata —
`CARGO_PKG_*` expands to *this* crate's identity. `AppInfo(pub
serde_json::Value)` is a concrete component the app registers (web-demo
does, with its own `env!`). Git/build metadata via a build script remains
**provisional** (LLD §6 unchanged; deferred by the increment-10 scope call).

`/metrics` delegates entirely to `observability::prometheus_scrape()` — the
actuator contains no metric code (LLD §5 division of labour intact).

---

## 5. Relationship to `rust-boot-observability`

| Concern | Home |
|---|---|
| tracing/logging/OTel pipeline, correlation attachment, redaction rules | `rust-boot-observability` (lld/08) |
| health/metrics/info/env/components **endpoints** | `rust-boot-actuator` (this crate) |
| metrics *recording* | `rust-boot-observability` + `metrics` facade (web layer) |
| metrics *exposition* | `rust-boot-actuator` `/metrics` |

The actuator owns **routing + serialization only**; it reads data produced
by observability and the core registry. Dependency edges (verified):
`actuator → { core, observability, axum, serde* }` — **not** on web.

---

## 6. Decisions log (previously open/proposed)

- **`HEALTH_INDICATORS` slice location** — resolved as proposed: core
  (protocol-agnostic; non-HTTP callers can `aggregate_health` too).
- **Liveness/readiness grouping** — resolved as proposed: one slice, a
  `group` filter (`?group=`); `Both` for dependency-free checks.
- **`InfoView.git` source** — **deferred**: build-script metadata did not
  ship in 10; `AppInfo` registration is the app's channel meanwhile.
- **Actuator authn/z** — **resolved (documented position)**: the actuator
  has **no built-in authentication**; it is mounted by the app, so the app
  controls exposure (bind address, reverse proxy, or wrapping the nest
  with routes that use `RequireAuth`/`CurrentUser`). `nest`ing under a
  guarded parent is deliberately left to composition — inventing an
  actuator-specific default would pre-empt increment 9's extractor-only
  model (HLD-01 N5).
- **`/actuator/loggers`** — still **deferred** (needs a reloadable filter;
  out of v1).
- **`/beans` naming** — **renamed `/components`** (scope decision
  2026-11-28, user-raised: "beans" is not Rust vocabulary); no alias ships
  — the mapping table carries the Spring correspondence instead.
