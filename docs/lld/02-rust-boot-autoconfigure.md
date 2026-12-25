# LLD — rust-boot-autoconfigure

**Purpose:** Specify how a Spring "starter" and its conditional auto-configuration become a **Cargo feature + `#[cfg]`-gated module composition** (ADR-0001), and how the config model (figment + serde) binds values into components. The invariant throughout: **compile-time chooses *which code* exists; runtime config supplies *values* to that code.**

**Feeds from:** HLD-01 §3–4, HLD-02 §3–4, ADR-0001/0003/0007/0008.

**Feeds into:** `lld/01` (slices/descriptors it populates), `lld/03`–`lld/05` (the wired capabilities), `lld/06` (starter mapping table).

> **Reconciled 2026-11-28 against the shipped Increment 11**
> (`docs/plans/increment-11-autoconfigure.md`). Material amendments:
> **§2.1 conditions are `TypeId`-based** (`Dependency` pairs), not the
> pre-revision string names — the ADR-0008 amendment made TypeId the only
> registry identity; **`register` receives `&Config`** (the sketch's
> `fn(&mut ContextBuilder)` could not read values, config loads inside
> `build()`); **`ContextBuilder::add`/`known_types`** are the module-facing
> surface (not the invented `register_config`/`register_component`);
> **no `FeatureSet` re-check** (§2.2 step 1 dropped — `#[cfg]` is the
> mechanism); **cross-rlib linking is not automatic** — new §2.4 records
> the anchor requirement; mutual exclusion shipped in this crate
> (`compile_error!` ×3), verified.

---

## 1. Feature taxonomy → crates

Single source of truth is the umbrella crate's `Cargo.toml` (HLD-01 §3 "avoid
feature-explosion" risk). "Starter" = a named feature group. Shipped shape
(abbreviated; `beans`→`components` fixed in the actuator row):

```toml
[features]
default = []
core = []                                       # always compiled: rust-boot-core
web           = ["dep:rust-boot-web", "rust-boot-web/otel", "dep:rust-boot-security", "dep:rust-boot-observability"]
http-client   = ["dep:rust-boot-http-client", "dep:rust-boot-observability", "rust-boot-autoconfigure/http-client"]
security      = ["dep:rust-boot-security"]
security-jwt  = ["security", "rust-boot-security/jwt"]
security-jwt-jwks = ["security-jwt", "rust-boot-security/jwt-jwks"]
security-session = ["security", "rust-boot-security/session"]
observability = ["dep:rust-boot-observability"]
data          = ["dep:rust-boot-data", "rust-boot-autoconfigure/data"]
data-seaorm   = ["data", "dep:rust-boot-data-seaorm", "rust-boot-autoconfigure/data-seaorm"]
data-sqlx     = ["data", "dep:rust-boot-data-sqlx", "rust-boot-autoconfigure/data-sqlx"]
data-diesel   = ["data", "dep:rust-boot-data-diesel", "rust-boot-autoconfigure/data-diesel"]
actuator      = ["dep:rust-boot-actuator", "observability"]
messaging     = ["dep:rust-boot-messaging"]
messaging-kafka = ["messaging", "rust-boot-messaging/kafka"]
messaging-confluent-kafka = ["messaging", "rust-boot-messaging/confluent-kafka"]
messaging-kafka-schema-registry = ["messaging-kafka", "rust-boot-messaging/kafka-schema-registry"]
messaging-amqp = ["messaging", "rust-boot-messaging/amqp"]
messaging-activemq = ["messaging", "rust-boot-messaging/activemq"]
messaging-rabbitmq = ["messaging", "rust-boot-messaging/rabbitmq"]
messaging-pulsar = ["messaging", "rust-boot-messaging/pulsar"]
messaging-ibm-mq = ["messaging", "rust-boot-messaging/ibm-mq"]
test          = ["dep:rust-boot-test"]
test-web      = ["test", "web", "rust-boot-test/web"]
experimental-transactional = ["rust-boot-macros/experimental-transactional"]
```

Mutual exclusion (ADR-0004 §Decision.4) is enforced here-in-earnest by
`rust-boot-autoconfigure/src/lib.rs`:

```rust
#[cfg(all(feature = "data-seaorm", feature = "data-sqlx"))]
compile_error!("data-seaorm and data-sqlx are mutually exclusive — enable exactly one (ADR-0004, ADR-0017)");
// ×3 for all pairs; the umbrella maps its data-* features onto these, so
// umbrella consumers get the same guarantee.
```

Only features with **content** exist in autoconfigure (`data-*`,
`http-client`) — no empty placeholder modules (increment-11 scope call).

---

## 2. Conditional composition — `#[cfg]` gating

Each capability's wiring is an `#[cfg(feature = "...")]`-gated module inside
this crate. Code that does not apply is not in the binary (ADR-0001
§Decision.2). Shipped module: `http_client` (default `BootHttpClient`).
Increment 12 deliberately added **no** modules: `LoopbackBus` is a dummy
transport and auto-registering it would hand every app an in-memory bus (a bug,
not a default), and `rust-boot-test` is a dev-dependency, outside the runtime
graph entirely. Modules appear when a starter has a *sync-constructible default
an app might want* — that is the bar.

### 2.1 The module descriptor (shipped shape)

```rust
// rust-boot-core/src/autoconfigure.rs

pub type AutoConfigureFn =
    for<'a, 'b> fn(&'a mut ContextBuilder, &'b Config) -> Result<(), ContextError>;

#[derive(Clone, Copy)]
pub struct AutoConfigureModuleDescriptor {
    pub name: &'static str,
    pub provides: &'static [Dependency],             // TypeId conditions (NOT strings)
    pub requires: &'static [Dependency],
    pub backs_off_if_present: &'static [Dependency], // @ConditionalOnMissingBean analogue
    pub features: &'static [&'static str],           // diagnostics only (R4)
    pub order: i32,                                  // total order, ties by name
    pub register: AutoConfigureFn,
}

pub const AUTOCONFIGURE_MODULES: …;                  // linkme slice
pub const fn condition<T: 'static>() -> Dependency;  // author helper
```

Registration is a five-line const static (the `#[auto_configure]` proc-macro
remains deferred — same decision pattern as health indicators):

```rust
// rust-boot-autoconfigure/src/http_client.rs
#[::rust_boot_core::__private::linkme::distributed_slice(::rust_boot_core::AUTOCONFIGURE_MODULES)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static HTTP_CLIENT_MODULE: &AutoConfigureModuleDescriptor = &AutoConfigureModuleDescriptor::new(
    "rust-boot:autoconfigure:http-client",
    &[condition::<BootHttpClient>()],
    &[],
    &[condition::<BootHttpClient>()],   // app-registered client wins
    &["http-client"],
    200,
    register_default_client,
);
```

Modules **cannot** construct async resources: `build()` is sync, so pools
(datasources) stay `ContextBuilder::register` in `main()`. Autoconfigure
defaults only **sync-constructible** values (plan R5 — a documented split,
not a TODO). `@ConditionalOnProperty`-style checks live inside a module's
`register` as ordinary `if config…` reads on the passed `&Config`.

### 2.2 Assembly-time evaluation (shipped)

In `ContextBuilder::build`, after config load, before graph validation:

```
known = builder registrations (add/register/register_dyn)
      ∪ COMPONENTS descriptors
      ∪ CONFIG_COMPONENTS descriptors
for module in sorted(AUTOCONFIGURE_MODULES, (order, name)):
    if any(backs_off_if_present ∈ known)  → skip        (debug-logged)
    if any(requires ∉ known)              → ContextError::Missing(module, type)
    module.register(builder, config)?
    known += module.provides ∪ builder.known_types()     // chain-visible
// everything a module added then flows through the SAME
// duplicate/cycle validation (ADR-0014) — no second container.
```

The three `@Conditional*` analogues (unchanged):

| Spring | rust-boot |
|---|---|
| `@ConditionalOnClass` | `#[cfg(feature = "...")]` — library presence is a compile-time Cargo concern |
| `@ConditionalOnMissingBean` | `backs_off_if_present` (TypeId-keyed) |
| `@ConditionalOnProperty` | a runtime check *inside* compiled code — `register` receives `&Config` (the amendment that makes this concrete) |
| `@Profile` | `ContextBuilder::profile` / config overlays (not code selection) |

### 2.3 Config binding shipped in core (ADR-0012 surface)

`ContextConfig` (`#[config(prefix = "context")]`, core
`context/propagation.rs`) binds `propagation: PropagationPolicy`; web's
`build_root_router` sources its `DefaultPropagator` from it (absent section
⇒ serde defaults ⇒ identical to pre-11 behavior). Path reconciliation:
ADR-0012 §1's `context.correlation.*` **maps to**
`context.propagation.correlation.*` (one policy tree, one type — noted on
ADR-0012/LLD-08 too). `HttpConfig` (prefix `http-client`) ships with the
module.

### 2.4 Cross-crate linking of slice entries (NEW — the sharp edge)

`linkme` sections are collected from **object files the linker actually
loaded**; a rlib CGU nothing references can be dropped, silently losing its
slice entries. `#[used]` (which linkme applies) prevents *discarding after
loading*, not *non-extraction from the archive*. Consequences:

- A crate holding registrations exposes an **anchor function**
  (`http_client_anchor`); the **final binary** keeps it with
  `#[used] static A: fn() = …anchor;` (the binary's objects are always
  loaded — proven by web-demo + the module tests).
- The umbrella keeps a best-effort hidden static, but cannot *guarantee*
  the chain (its own TU may go unextracted when only re-exports/macros are
  used) — apps depending on the umbrella alone that never otherwise touch
  the starter should add the same one-line anchor.
- Verified in practice: web-demo's live `/actuator/components` lists the
  module CGU's `HttpConfig` descriptor, and `/propagate` resolves
  `Inject<BootHttpClient>` with no manual registration.

---

## 3. Config model — figment + serde

All shipped in core (`rust-boot-core/src/config.rs`); written against the code as
it exists rather than the original sketch.

**Sources and precedence** — `ConfigBuilder::build`, lowest to highest:

```
1  {dir}/application.toml                     dir defaults to "." (process cwd)
2  {dir}/application.yml
3  {dir}/application-{profile}.toml / .yml    profile from .profile(..) or RUST_BOOT_PROFILE
4  programmatic layers                        toml_str / yaml_str / merge, in call order
5  environment                                RUST_BOOT_* variables
6  CLI args                                   --key.value=… (highest)
```

One consequence worth saying out loud because it bites examples: a value set in
**code** (layer 4) silently shadows the same key in a config **file** (layers 1–2).
That is why `examples/web-demo/application.yml` holds the tunables and the code
keeps only its test overlay plus the redaction bait.

**Env/CLI nesting** (`VarSource`): strip the prefix, split on `__` (env) or `.`
(CLI), lowercase every segment — `RUST_BOOT_DB__MAX_CONNECTIONS=7` →
`db.max_connections`. Values are parsed figment-style, so `"7"` arrives as a
number rather than a string.

**Relaxed binding is per layer, not global** — the usual cause of "my config did
nothing":

| Key shape | Spellings accepted |
|---|---|
| field of a `#[config]` struct | its Rust name **and** the kebab alias the macro emits (`timeout_ms` / `timeout-ms`) |
| field of a nested plain serde type | only what that type's own serde attributes allow. The policy tree is `#[serde(rename_all = "kebab-case")]`, so `allowed-hosts` binds and `allowed_hosts` is a startup error |
| camelCase (`maxConnections`) | **not supported** (analysis §4.4) |

**Typo handling is also per layer** — strictness rejects *unknown* keys, it does
not move what binds. Framework-owned schemas (`ContextConfig`, `HttpConfig`,
`DataConfig`, `ObservabilityConfig`, marked `#[config(…, strict)]`, and the
nested propagation policy structs, which carry `deny_unknown_fields` directly)
**fail startup** on a key that no field or alias matches, naming the accepted
fields — e.g. `unknown field: found \`timeout-mss\`, expected …`. An app
`#[config]` struct without `strict` keeps the old behavior: unknown keys are
ignored, so a section may hold values read via `Config::get`. Remaining open
items, recorded in `progress-plan.md` §8: camelCase aliases; snake spellings for
nested policy fields (currently a loud error, not yet a binding); env/CLI cannot
address a **kebab-case prefix** (`RUST_BOOT_HTTP_CLIENT__*` ≠ `http-client`); an
env leaf colliding with a kebab-authored file key fails with serde's `duplicate
field`; and a non-UTF-8 `RUST_BOOT_*` variable panics inside `std::env::vars()`
instead of returning a `ConfigError`.

**Injection forms**: `#[config(prefix = "…")]` structs bound as components and
injected as `Arc<Cfg>`; `Config::get::<V>("dotted.path")` for ad-hoc reads;
`Config::extract_prefix::<T>(prefix)`, which is what the descriptors use. The
deferred `Config<T>` web extractor (§3.4 of the sketch) remains open. Live
surfaces: `ContextConfig` (11), `HttpConfig` (11), and the file-driven
`examples/web-demo/application.yml` (14).

---

## 4. The compile-time/runtime split (the ADR-0001 invariant)

| Question | Decided by | Mechanism |
|---|---|---|
| *Does this code exist at all?* | compile time | Cargo features + `#[cfg]` |
| *Which default instances exist?* | **startup, once** | `AUTOCONFIGURE_MODULES` evaluated in `build()` against TypeIds — no runtime re-selection, no mutable container after |
| *What values does this code use?* | runtime | merged `Figment` → typed config |
| *Can a condition re-select code?* | **never** | value checks only inside compiled code |

---

## 5. Decisions log (previously proposed/open — resolved 2026-11-28)

- **`AutoConfigureFn` signature** — resolved, *amended*: `fn(&mut
  ContextBuilder, &Config)` (§2.1 amendment; the original could not read
  values).
- **Condition identity** — resolved: `TypeId` (`Dependency`) — string names
  from the pre-revision sketch rejected (ADR-0008 amendment).
- **`order: i32` vs before/after DAG** — resolved: total order + name tie,
  as proposed.
- **Relaxed binding / injection default** — unchanged (§3, already shipped).
- **Starter granularity (HLD-01 open Q3)** — resolved by ADR-0017 + its
  sequencing amendment: seaorm + sqlx shipped (6a); diesel re-sequenced;
  `data-diesel` remains a scaffold.
- **`#[auto_configure]` proc-macro** — deferred (with the 6b macro pass);
  manual const statics are the shipped registration form.
- **Datasource auto-registration** — resolved *out*: async creation vs sync
  `build()` (R5); `main()` registers pools. Revisit only alongside an
  async-build decision.
- **Link-anchor requirement** — new §2.4 (discovered while wiring the demo;
  the initial cross-rlib test run failed exactly this way before the anchor
  existed).
