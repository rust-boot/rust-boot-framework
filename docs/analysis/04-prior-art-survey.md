# Prior Art Survey — Rust Framework Landscape

**Purpose:** Survey the existing Rust ecosystem pieces that a Spring Boot-like framework
("rust-boot") would either **build on**, **compete with**, or **learn from**. For each
item: what it provides, maturity, license, and the *gap* it leaves that rust-boot would
fill. The concluding "gap analysis" table is the actionable output of this phase.

> **Knowledge-cutoff note:** specifics below reflect knowledge as of early 2026. Crate
> versions, star counts, and maintenance status change; treat exact numbers as
> indicative, not authoritative. Where I am uncertain I flag it explicitly. Notable
> recent event: **`spring-rs` was renamed/migrated to `summer-rs`** (the `spring-rs`
> GitHub org now redirects there); both names appear in the wild.

**Feeds into:** `03-rust-translation-challenges.md` (crates named there are inventoried
here) and `docs/hld/01-architecture-overview.md` (which decides what to reuse vs. build).

---

## 1. Full-ish frameworks

| Project | What it provides | Maturity / License | vs. Spring Boot gap |
|---|---|---|---|
| **spring-rs / summer-rs** | Explicit Spring Boot *clone*: plugin system (`Plugin`), `spring-web` (axum-based HTTP + routing macros), `spring-sqlx` (sqlx integration + `ConnectPool` component), config via toml, shared component registry between plugins (e.g., a socketio handler can inject the sqlx pool). | Early/mid; MIT. ~1k stars; created 2024; small maintainer base. Uncertain long-term trajectory after the rename. | Closest in *name* but not in *depth*: thin plugin layer, no compile-time DI graph, no `@Conditional*`/auto-config evaluation, no transactions, limited data story. |
| **Rocket** | Full web framework: attribute-macro routing, request guards (extractor-like), fairings (middleware), managed state (typed `State<T>`), form/data guards. | Mature (0.5 stable); MIT/Apache-2.0. Maintenance slowed at times; uncertain cadence. | Web-only; no DI container, no data/config/observability batteries. Its "managed state" is a per-app registry, not a DI graph. |
| **loco-rs** | Rails-inspired, batteries-included: generators (models/controllers/jobs/mailers/auth), MVC, migrations, background jobs, auth, mailers; axum + SeaORM under the hood; `#[derive]`-driven conventions. | Actively maintained, growing; MIT/Apache-2.0. Strong "convention over configuration" DX. | Closest in *philosophy* (batteries-included), but Rails-shaped, not Spring-shaped: no IoC container, no auto-configuration/conditional wiring, no Spring Data-style repositories or declarative transactions; opinionated project layout. |

**Takeaway:** nothing in the ecosystem is a *Spring Boot* clone with a real IoC/DI +
auto-configuration core. `loco-rs` proves batteries-included is viable and popular;
`spring-rs` proves the *name* has been attempted but the depth is shallow. rust-boot's
differentiator is the **IoC/auto-configuration core**, not the web layer.

## 2. Web

| Project | What it provides | Maturity / License | Gap |
|---|---|---|---|
| **axum** | Ergonomic async HTTP on tower + hyper; typed extractors (`FromRequest`/`FromRequestParts`), `Router`, `IntoResponse`, middleware via `tower::Layer`, `State<T>` injection. | Very mature, de-facto standard; MIT. | No DI/auto-config/data; extractors are the *seed* of a DI pattern but not a container. |
| **actix-web** | Fast actor-based web framework; extractors, guards, middleware, own service abstraction (not tower). | Very mature; MIT/Apache-2.0. | Same as axum, plus its middleware model is not tower-compatible. |
| **tower** | Composable service/layer middleware abstraction (`Service`, `Layer`), retry/timeout/limit/concurrency primitives. | Very mature; MIT. | Middleware only; no routing/DI. The natural substrate for Spring-style filters/interceptors. |

**Takeaway:** adopt **axum + tower** as the web substrate; do not re-implement HTTP. The
Spring-flavored layer (routing conventions, error mapping, validation, filters) sits on
top.

## 3. DI / IoC attempts in Rust

| Project | What it provides | Maturity / License | Gap |
|---|---|---|---|
| **shaku** | Compile-time DI: `#[derive(Component)]`/`#[derive(Provider)]` proc macros, `Module` grouping, `Arc`-based injection, `Interface` trait abstraction for mocking. | Stable-ish (0.6.x), slow-moving; MIT. Dependency *registration* is explicit (`Module`), resolution checked at startup, not a fully compile-time graph. | No auto-discovery, no conditional/config-driven wiring, no lifecycle/scope model beyond singleton. |
| **dilib** | Compile-time DI with a container built via a builder macro; supports singleton/prototype, generics, trait injection. | Early, small community; license varies (MIT). Uncertain maintenance. | Limited ecosystem; essentially an experimental proof of the *concept* rust-boot would productize. |
| **bevy's system registry / `App` + `Resource`** | ECS-style: systems are functions with typed parameters pulled from a `World`; `Resource`/`Query` as "dependencies"; `add_system`/`add_plugin`. | Very mature (game engine core); MIT/Apache-2.0. | Game-oriented; but its **type-driven parameter injection** (`SystemParam`) is a powerful conceptual model for a Rust DI container — worth studying, not reusing. |
| **`inventory` / `linkme` / `ctor`** | Distributed-slice registration: items submit themselves into a linker-collected global list. | Mature, widely used; MIT/Apache-2.0. | The *mechanism* behind compile-time auto-discovery; not a DI framework by themselves. |

**Takeaway:** `shaku`/`dilib` demonstrate compile-time DI is possible but none has won the
ecosystem, and none includes auto-discovery or auto-configuration. **bevy's
`SystemParam`** is the best prior-art for type-driven injection; **`inventory`/`linkme`**
is the enabling mechanism for zero-config registration.

## 4. Configuration

| Project | What it provides | Maturity / License | Gap |
|---|---|---|---|
| **figment** | Layered config providers (defaults, file, env, profile), `serde`-based typed extraction, profiles. | Mature; MIT/Apache-2.0. | No relaxed binding (kebab/snake/camel/env unification); profiles exist but less Spring-like. |
| **config-rs** | Layered file/env merge across YAML/TOML/HOCON/JSON. | Mature; MIT/Apache-2.0. | Merging model is less elegant for profile overlays; no relaxed binding. |
| **envy** | Direct env-var → typed struct binding via serde renames. | Mature; MIT. | Single source (env only); no layering. |

**Takeaway:** `figment` is the base; relaxed binding is the missing signature feature
rust-boot should add.

## 5. Data

| Project | What it provides | Maturity / License | Gap |
|---|---|---|---|
| **sqlx** | Async, compile-time-checked SQL (macros validate against live DB); pools; migrations (`sqlx migrate`). | Very mature; MIT/Apache-2.0. | Raw SQL, no entity/repository model, no query derivation, no dirty-check/lazy-load. |
| **SeaORM** | Async entity-centric ORM; `EntityTrait` with `find_*`, relationships, migrations, transactions. | Mature, active; MIT/Apache-2.0. | No lazy loading (explicit `.find_related`), no dirty checking; repository/derivation layer must be built on top. |
| **Diesel** | Compile-time typed query DSL; strong static safety; sync-first (async via `diesel-async`). | Very mature; MIT/Apache-2.0. | Steep learning curve; less "entity" shaped; not async-native by default. |
| **rbatis** | Async ORM with dynamic SQL, codegen, plugin system. | Mature in CN ecosystem; Apache-2.0. | Smaller non-CN community; JSON-first dynamic SQL differs from JPA model. |

**Takeaway:** SeaORM is the closest to "JPA entities" and pairs with loco-rs's choices;
sqlx is the control/compile-time-SQL path. A Spring Data JPA-like *repository + query
derivation* layer is the gap.

## 6. Observability

| Project | What it provides | Maturity / License | Gap |
|---|---|---|---|
| **tracing** | Structured, span-based logging; `#[instrument]`; subscribers. | Very mature, standard; MIT. | Logging/tracing only; no metrics or health/actuator endpoints. |
| **`metrics` + `metrics-exporter-prometheus`** | Metrics facade + Prometheus exporter. | Mature; MIT. | No built-in HTTP endpoints; wiring to axum is manual. |
| **opentelemetry / opentelemetry-otlp** | Distributed tracing (OTLP export, W3C propagation). | Mature; Apache-2.0. | Low-level; needs integration glue. |
| **axum-prometheus** | Prometheus metrics middleware + `/metrics` endpoint for axum. | Mature; MIT. | Metrics only; no health/env/beans-equivalent. |
| **(no crate)** actuator-like health/`info`/`env`/`beans` | — | — | The *entire* actuator surface is the gap: health checks, info, config dump, "what beans are wired," log-level control. |

**Takeaway:** `tracing` + `metrics` + a health endpoint are the base; the Spring
**actuator** (esp. health groups and "show me the wired graph") is a differentiator
rust-boot can build.

## 7. Validation, Error handling, Misc.

| Project | What it provides | Maturity / License | Gap |
|---|---|---|---|
| **validator** | `#[derive(Validate)]` with `#[validate(length, email, …)]` field attrs; custom validators. | Mature; MIT. | The direct `jakarta.validation` analogue; integrates manually with axum extractors. |
| **thiserror** | `#[derive(Error)]` for typed error enums with `Display`/`source`/`#[from]`. | Very mature; MIT/Apache-2.0. | The basis for `@ControllerAdvice`-style error mapping. |
| **anyhow** | Opaque `Box<dyn Error>` ergonomics for application code. | Very mature; MIT/Apache-2.0. | Internal errors; not for the public HTTP error contract. |
| **refinery / sqlx migrate** | Versioned schema migrations (Flyway/Liquibase analogue). | Mature; MIT. | Lacks some Flyway features (repeatable/undo migrations, callbacks). |
| **deadpool / bb8 / r2d2** | Async/sync connection pools (incl. HikariCP-analogue). | Mature; MIT/Apache-2.0. | Fine as-is; rust-boot just wraps/registers them. |
| **moka** | High-performance in-memory cache (Caffeine analogue). | Mature; MIT/Apache-2.0. | Needs a `@Cacheable`-style guard wrapper to be Spring-flavored. |
| **tokio-cron-scheduler / tokio::spawn** | Scheduling + async task spawning. | Mature; MIT. | The `@Scheduled`/`@Async` analogues. |
| **mockall / mockito** | Auto-mock generation for traits (`mockall`) and HTTP mocking (`mockito`). | Mature; MIT. | Basis for `@MockBean`/test-slice seams. |
| **testcontainers** | Ephemeral real deps (Postgres/Redis/Kafka) in Docker for tests. | Mature; MIT. | Direct analogue of Testcontainers. |

---

## Gap analysis — what a Spring Boot-like layer must ADD

| Gap (Spring capability with no Rust equivalent) | Candidate existing piece to build on | Build from scratch? |
|---|---|---|
| IoC container / bean registry / constructor injection | `inventory`/`linkme` (registration) + `shaku`/`dilib` ideas | **Yes** — the core; build a compile-time-graph registry, likely beyond shaku's model |
| Auto-discovery of components (scanning) | `inventory`/`linkme` + proc macros | **Yes** — thin, but no off-the-shelf "component registry" exists |
| Auto-configuration / conditionals / starters | Cargo features + `cfg` + type-level registry | **Yes** — the differentiator; no crate does this |
| Declarative transactions | `sqlx`/SeaORM transaction types | **Partial** — build a guard + (maybe) macro; the primitive exists |
| Repository + query derivation (Spring Data JPA) | SeaORM `EntityTrait` / `sqlx` | **Yes** — macro-generated CRUD/finders on top |
| Relaxed binding config | `figment` | **Partial** — build a canonicalizer layer |
| Actuator (health/metrics/env/beans/loggers) | `tracing` + `metrics` + axum | **Yes** — build endpoints; reuse existing crates for the data |
| `@ControllerAdvice` error mapping / `ProblemDetail` | `thiserror` + `IntoResponse` | **Partial** — build a typed error-to-response layer |
| Validation integration | `validator` | **Partial** — just glue to extractors |
| Test slices / partial-context testing | `mockall` + the DI registry | **Yes** — compile-time subgraph selection |
| Method security / AOP pointcuts | (none — out of scope) | **No** — document as non-goal |
| Bean lifecycle (start/stop ordering) | `Drop` (inadequate) | **Yes** — explicit `Lifecycle` trait |

---

## Open Questions

1. **Relationship to `summer-rs`/`loco-rs`** — do we treat them as competitors to
   differentiate from, or prior art to cite/learn from? (Current recommendation: learn,
   don't fork; rust-boot's identity is the IoC/auto-config core they both lack.)
2. **DI registry — build on `inventory`+`linkme`, or `shaku`, or greenfield?** This is
   the highest-stakes reuse decision and depends on how much compile-time graph power we
   need vs. `shaku`'s startup-checked model.
3. **Web substrate commitment** — axum + tower is recommended, but committing to it
   early (vs. abstracting) constrains middleware reuse; confirm in HLD.
4. **ORM alignment** — SeaORM (entity parity, loco-rs aligned) vs. sqlx (control,
   compile-time SQL): which is the *default* starter, and is the other still supported?
5. **License/stewardship** — many surveyed crates are small/early (spring-rs's rename is
   a cautionary tale); do we depend on single-maintainer crates for core functionality, or
   minimize deps and own the core ourselves?
