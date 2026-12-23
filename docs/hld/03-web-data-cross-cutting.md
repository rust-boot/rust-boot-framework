# rust-boot High-Level Design — Web, Data, and Cross-cutting Concerns

**Purpose:** This document defines the three outward-facing surfaces of rust-boot: the web
layer (controllers → axum routers, extractors, middleware/advice), the data layer (the
pluggable data-access boundary, repositories, transactions), and the cross-cutting
concerns that span both (observability/actuator, testing). It specifies *what* these
surfaces look like and how they compose — not their final Rust types (that is LLD). It
assumes ADR-0004 (SeaORM default, pluggable boundary) and ADR-0005 (axum + tower + tokio).

**Feeds into:** `lld/03-rust-boot-web.md` (routing, handlers, extractors, middleware),
`lld/04-rust-boot-data.md` (transactions, repositories, migrations),
`lld/05-rust-boot-actuator.md` (health, metrics, info),
`lld/07-rust-boot-http-client.md` (propagation policy, outbound client),
`lld/08-rust-boot-observability.md` (tracing/OTel/redaction), and
`lld/06-mapping-table.md` (Spring concept → rust-boot equivalent).

---

## 1. Web

### 1.1 `@Controller`-style grouping → axum routers

Spring's `@Controller` + `@RequestMapping` family compiles down to a **single axum
`Router`** built at startup from macro-generated routing tables. There is no front
controller and no runtime method scanning: the `#[controller]` proc macro emits static
route metadata that `rust-boot-web` assembles into nested `Router`s.

```
#[controller("/orders")]
impl OrderController {
    #[get("/{id}")]   async fn get(id: Path<u64>, state: State<AppContext>) -> ... { }
    #[post("")]       async fn create(body: Json<OrderReq>) -> ... { }
}

// compiles to: Router::new().route("/orders/{id}", get(OrderController::get))
//                        .route("/orders",     post(OrderController::create))
```

Mapping table — Spring → axum/rust-boot:

| Spring | rust-boot (axum) |
|---|---|
| `@RequestMapping` / `@GetMapping` / `@PostMapping` | `#[controller]` path prefix + `#[get]`/`#[post]`/`#[put]`/`#[delete]`/`#[patch]` on methods |
| `@PathVariable`, `@RequestParam`, `@RequestBody` | axum extractors: `Path`, `Query`, `Json` (serde) |
| `@ModelAttribute` / form binding | `Form` extractor + serde |
| `@RequestHeader`, `Principal` | `HeaderMap` / custom auth extractors |
| `@ResponseBody` + Jackson | `IntoResponse` + serde (`Json<T>`) |
| View resolution / templates | out of scope for v1 (JSON-first); optional later |

### 1.2 Handlers, extractors, and DI injection

Handlers are plain typed `async fn`s. **DI injection happens at the extractor boundary**
(ADR-0005): a handler receives its dependencies through `FromRequestParts`/`FromRequest`
state rather than a parallel system.

```
// pseudo-code signature sketch
async fn get(
    Path(id):      Path<u64>,              // path param
    State(ctx):    State<AppContext>,      // context (config, registry, publisher)
    svc:           Inject<OrderService>,   // injected component (DI) — see ADR-0011
    auth:          CurrentUser,            // custom auth extractor
) -> Result<Json<Order>, AppError>
```

- `State<AppContext>` is the universal entry; `Inject<T>` is the typed DI seam
  (ADR-0011). It expands to an `Extension<Arc<T>>`-backed lookup; `#[inject] svc:
  OrderService` is optional sugar for the same thing.
- **No nested injection, no bare-type inference**: the macro passes standard extractors
  through untouched and only rewrites explicit `Inject<T>`/`#[inject]` markers.
- Extractors are **startup-time checked**: the `#[controller]` macro emits the injected
  type list, and context build fails fast if any referenced component is unregistered
  (ADR-0011 corrects the earlier "compile-time checked" wording).

### 1.3 Routing ergonomics

- Path prefixes nest; `#[controller("/api/v1")]` + method-level paths compose.
- A macro-generated router table is merged with any hand-written `axum::Router` for
  escape-hatch routes (e.g. third-party endpoints, SPA fallbacks).
- Validation: `validator` derives run at the extractor boundary — a `Validated<Json<T>>`
  or an automatic check inside the generated handler turns `#[validate]` failures into a
  typed 400 `ProblemDetail` before the body reaches the service.

---

## 2. Middleware / advice (tower layers)

Spring's filters, interceptors, and `@ControllerAdvice` collapse into **tower layers**
wrapping the router — the single cross-cutting mechanism.

| Spring | rust-boot (tower) |
|---|---|
| Servlet `Filter` / `OncePerRequestFilter` | `tower::Layer` (e.g. `tower-http::trace`, request-id, CORS) |
| `HandlerInterceptor` (pre/post handler) | a custom layer that runs before/after the service call |
| `@ControllerAdvice` + `@ExceptionHandler` | an error-mapping layer + `IntoResponse` for the typed error |
| Security filter chain | auth middleware (`require_authenticated`) + `Principal`/`CurrentUser`/`RequireAuth` extractors (ADR-0020); browser sessions via `SessionAuthenticator` + CSRF middleware (ADR-0022) |
| `@PreAuthorize("hasAnyRole(…)")` | `RequireAnyRole<R: RoleSet>` extractor (403) or `principal.has_any_role(&[…])` in a guard; pointcut interception stays out (HLD-01 N5) |
| `@CrossOrigin` / CORS config | `tower-http::cors::CorsLayer` |
| Micrometer / tracing filter | `tower-http::trace` + `tracing` span propagation |

Standard layer stack (ordered outer→inner):

```
Request → [ trace/request-id ] → [ CORS ] → [ CSRF ] → [ auth ] → [ error-mapping ] → Router → Response
```

### 2.1 Error mapping → `ProblemDetail`

- Handlers return `Result<T, AppError>`; `AppError` is a `thiserror`-derived enum
  (framework-defined variants + user-extensible).
- A centralized mapping layer converts `AppError` variants to HTTP status + RFC 7807
  `ProblemDetail` (type, title, status, detail, instance). This is the direct analogue of
  `@ControllerAdvice`.
- `anyhow`/`Box<dyn Error>` is allowed *internally*, converted to a typed boundary error
  at the handler edge; panics map to 500 via a catch-unwind layer as a safety net only
  (never as control flow).

```
// sketch: one variant → one HTTP contract
AppError::NotFound { .. }     => 404 ProblemDetail
AppError::Validation { .. }   => 400 ProblemDetail
AppError::Conflict { .. }     => 409 ProblemDetail
_                             => 500 ProblemDetail (internal, sanitized)
```

### 2.2 Authentication and authorization (ADR-0020)

Authentication and authorization are two mechanisms with two distinct failure codes:

| Concern | Mechanism | Failure |
|---|---|---|
| Credential → verified facts | `Authenticator` (ships `JwtAuthenticator` under `jwt`/`jwt-jwks` and `SessionAuthenticator` under `session`), run by `middleware::require_authenticated` | **401** (`AuthError` → `AppError::Unauthorized`) |
| Browser session state | `SessionStore` (`load`/`save`/`delete`/`touch`; in-memory shipped, DB-backed behind the same trait) + `SessionManager` (login/logout cookie ownership) | 401 when no valid session |
| CSRF for cookie auth | `middleware::require_csrf` (double-submit cookie vs `X-CSRF-Token`, constant-time) on unsafe methods | **403** (`AppError::Forbidden`) |
| Per-handler role requirement | `RequireAnyRole<R: RoleSet>` extractor, or `principal.has_any_role(&[…])` in the handler/service | **403** (`AppError::Forbidden`) |
| Group/URL-level requirement | `route_layer(require_authenticated)` over a router group | 401 before the handler runs |

- The verified `Principal { subject, roles, authorities, claims }` is request-local: it is stored
  in request extensions, **not** in `SecurityContext`, because that context is propagated
  outbound (ADR-0006). Forwarding identity is a separate, explicit propagation policy.
- Session cookies are opaque lookup keys (no identity, no PII) and are terminated at the
  boundary: `BootHttpClient` never forwards inbound cookies (ADR-0006/0012, ADR-0022, LLD-07).
  Login rotates the id (fixation), logout deletes the row.
- Role/authority strings are normalized once at the authentication boundary (`Role::parse`
  strips `ROLE_`/`SCOPE_`), so predicates compare bare names.
- JWT configuration lives at `security.jwt.*` and names exactly one key source
  (`jwks-url` | `public-key` | `secret`); zero or multiple sources abort startup.
- SpEL is still not the predicate language (HLD-01 N6): role checks are typed Rust. A
  runtime policy language (CEL) would be an optional, separately decided layer.

### 2.3 Request deadline (ADR-0025)

`server.request-timeout-ms` bounds the whole inbound request (body extraction,
extractors, handler). It is opt-in: absent or `0` installs no layer, so streaming
and long-poll endpoints keep their current behavior.

- Enforced by `RequestTimeoutLayer` (`tokio::time::timeout`), placed **inside
  `ContextLayer`** (the timeout response keeps the correlation echo) and
  **outside the router**.
- Expiry returns **504 `application/problem+json`** (`AppError::Timeout`, kind
  `https://rust-boot.dev/errors/timeout`) and drops the handler future, which
  cancels its in-flight downstream calls.
- It bounds the response future, not a streamed body, and it is not a
  replacement for hyper's connection-level read/idle timeouts (not exposed by
  `axum::serve`).
- Invalid values fail startup (`WebError::InvalidConfig`), never a request-time
  panic.

The outbound half of the budget lives at `http-client.*` (ADR-0026, HLD-04 §6).

---

## 3. Data

### 3.1 The pluggable data-access boundary (pool + executor/tx)

ADR-0004 mandates a **narrow** trait boundary, not a full ORM abstraction. The boundary
exposes exactly what transactions/repositories/observability need, and nothing more:

```
// conceptual — narrow on purpose (pool + executor/tx)
trait DataAccess {
    type Pool;
    type Executor;      // a connection/tx that can run queries (read + write)
    async fn begin(pool: &Self::Pool) -> Result<Self::Executor>;
    // commit/rollback live on the transaction guard, not on this trait
}
```

- **SeaORM's `DatabaseConnection`/`Transaction` and sqlx's `Pool`/`Transaction` already
  satisfy this boundary**, which is the low-friction escape hatch ADR-0004 promises.
- The boundary deliberately does **not** abstract query building, entity mapping, or query
  derivation — those are ORM-specific and live *inside* each integration crate. This
  guards against the boundary growing into a leaky, half-baked ORM abstraction.

### 3.2 SeaORM default + repository ergonomics

- `rust-boot-data-seaorm` is the default, fully-supported path (ADR-0004): entities,
  async repositories, relationships (`.find_with_related`), and transaction guards.
- Repositories are traits over entities (`trait OrderRepo`) with generated CRUD
  implementations; the service depends on `Arc<dyn OrderRepo>` (or a concrete impl) so
  tests can substitute `mockall` mocks.
- **Query-derivation sugar lives SeaORM-side only.** A `#[derive(Repository)]`/finder
  macro (Spring Data JPA's `findByEmail(..)` analogue) is generated *inside*
  `rust-boot-data-seaorm`, never in the shared `rust-boot-data` abstraction — per
  ADR-0004's "each integration owns its own ergonomic sugar."
- **Lazy loading / dirty checking are explicitly absent** (N3, `01-architecture-overview`):
  relationships load eagerly or via explicit `.find_related`; N+1 is documented, not hidden.

### 3.3 Migrations

- Schema migrations use the chosen stack's tool: `sea-orm-cli` migrations or `sqlx migrate`
  (the Flyway/Liquibase analogue). The context runs pending migrations at startup behind a
  config flag (off in tests by default).

---

## 4. Transactions

### 4.1 The guard type (supported — ADR-0002)

The first-class transaction API is an **explicit guard value** that owns the borrowed
connection for the duration of its scope:

```
// lifecycle (not a final type)
let mut tx = pool.begin().await?;        // guard acquires the connection
save(&mut tx, ..).await?;                // participates via &mut tx (executor)
decrement(&mut tx, ..).await?;
tx.commit().await?;                       // explicit commit on the happy path
// early return / Err ⇒ Drop runs rollback automatically (RAII)
```

- **Borrow-checker-enforced scope**: the guard cannot outlive its owner; the connection
  cannot leak past the transaction.
- **Commit/rollback is explicit and auditable** — the idiomatic Rust answer to
  `@Transactional` (analysis §4 option A), and the substrate on which the optional macro
  is built.

### 4.2 `#[transactional]` macro (experimental — ADR-0002)

The `#[transactional]` attribute macro is an **opt-in, unstable** convenience layer behind
the `experimental-transactional` feature:

- It rewrites an `async fn` body to open a guard, run the body, and commit/rollback on the
  outcome — syntactic sugar over §4.1.
- **Soundness contract (task-local + panic-on-escape):** the macro may use a
  task-local ambient executor; if the transaction would escape its intended scope (across
  an unmanaged `.await`/`spawn` boundary), the macro **panics (or refuses to compile)**
  rather than silently misbehave — per ADR-0002's explicit requirement.
- **Clearly labeled experimental:** no semver guarantee, no stability promise, and it may
  be dropped permanently if the async-safety hazards cannot be made sound. Docs and
  examples always present the guard form (§4.1) as the default.

---

## 5. Observability / actuator

### 5.1 Tracing, logging, and correlation (rust-boot-observability)

Observability lives in its own crate, `rust-boot-observability` (ADR-0006), distinct
from `rust-boot-actuator` (endpoints). See `04-context-propagation.md` for the full
model; the highlights:

- **Tracing:** `tracing` is the logging substrate; `#[instrument]` on services and a
  `tower-http::trace` layer give per-request spans with W3C propagation via
  `tracing-opentelemetry`/`opentelemetry-otlp` (optional). No bespoke tracing system.
- **Log format:** the fmt layer's line shape is configuration, not code
  (`observability.log-format` / `log-pattern`, a log4j-style subset; ADR-0021,
  LLD-08 §6). `%X{trace_id}` is the MDC analogue; JSON output stays available for
  machines.
- **Correlation:** the `ContextLayer` (from core, see `04`) attaches
  `correlation_id`/`trace_id`/`span_id`/`http.method`/`path`/`service` to every
  request span; trace IDs come from the active OpenTelemetry trace, never a parallel store.
- **Redaction:** `Authorization` and other secrets are never logged or placed in
  tracing baggage; sensitive headers are redacted in error reporting.
- **Metrics:** the `metrics` facade + `metrics-exporter-prometheus`; a metrics
  middleware emits request/error/timing counters, and the actuator `/metrics`
  endpoint exports them.

### 5.2 Health / info / introspection (the actuator)

`rust-boot-actuator` exposes the operational surface Spring's actuator provides, scoped to
what a compile-time world can honestly answer:

| Endpoint | Spring analogue | rust-boot content |
|---|---|---|
| `/actuator/health` | `health` (with groups, readiness/liveness) | liveness + readiness checks over registered health indicators (DB pool, deps) |
| `/actuator/info` | `info` | build info, git commit, feature set |
| `/actuator/metrics` | `metrics` + Prometheus | `/metrics` (Prometheus scrape) |
| `/actuator/env` | `env` | merged config view (redacted secrets) |
| `/actuator/beans` | `beans` | the **wired component graph** — a differentiator: "show me what was compiled in and wired" (depends on the registry introspection from `02-core-abstractions` §5) |

### 5.3 Graceful shutdown

See `02-core-abstractions.md` §5.2: signal → stop accepting → drain (bounded timeout) →
`Lifecycle::stop()` reverse order → drop singletons.

### 5.4 Caching (rust-boot-cache, ADR-0028)

Caching is a cross-cutting capability, not a web or data detail: the boundary
lives in its own crate and is consumed by any layer.

```rust
// rust-boot-cache
let caches = ctx.get_dyn::<dyn CacheManager + Send + Sync>()?;
let users = caches.cache("users");                  // created on demand, namespaced

let user: User = users.get_or_load("42", || async { repo.find(42).await })
    .await?;                                       // serde-backed; cache errors fall through
```

The shape mirrors Spring Boot's cache support with the ADR-0001 translation:

| Spring Boot | rust-boot |
|---|---|
| `spring-boot-starter-cache` | umbrella feature `cache` (a starter is a feature group) |
| `Cache` / `CacheManager` | object-safe async traits in `rust-boot-cache` |
| `spring.cache.type=simple\|caffeine\|redis\|none` | `cache.type=simple\|moka\|redis\|valkey\|none` + Cargo provider features |
| `spring.cache.cache-names` | `cache.cache-names` (eager names; others are created on demand) |
| `@ConditionalOnMissingBean(CacheManager)` | `AutoConfigureModuleDescriptor` back-off on `dyn CacheManager` |
| `@Cacheable`/`@CachePut`/`@CacheEvict` | **deferred** — no runtime proxies (HLD-01 N1/N2); the programmatic seam ships first |

Provider choice is two-dimensional on purpose: the Cargo feature decides
*which backends exist in the binary* (compile time, ADR-0001), `cache.type`
decides *which one is active* (runtime). A configured type whose feature is
not compiled in is a startup error, never a silent downgrade. The default
`simple` provider is dependency-free; `moka`, `redis` and `valkey` are opt-in.

Remote providers (`redis`, `valkey`) construct their client synchronously and
connect lazily on first use, because `AppContext::build()` is sync and a cache
outage must not prevent startup; `warm_up()` is the opt-in fail-fast hook.
Keys are namespaced `<prefix>:<cache-name>:<key>` and `clear()` is
namespace-scoped (`SCAN` + `DEL`), never a server-wide flush.

The declarative layer (ADR-0029) is a set of body-rewrite macros rather than
proxies: `#[cacheable]`, `#[cache_put]` and `#[cache_evict]` on async methods
take an explicit `manager = <expr>` (a DI-injected `CacheManager`), a key
expression and an optional TTL. Cache failures are fail-open, and cache
attributes must sit above `#[pre_authorize]` so a cache hit can never skip the
authorization guard.

---

## 6. Testing

> **Reconciled 2026-11-28 against the shipped Increment 12**
> (`docs/plans/increment-12-messaging-test.md`). Tier (a) ships as
> `rust-boot-test::TestApp` + a `mockall` re-export; **tier (b) ships too**, as a
> `TypeId` prune over the descriptor slices (`ContextBuilder::exclude`) rather
> than a `#[web_slice]` proc-macro — the macro stays deferred with the other
> macro work. The `@DataJpaTest` row is **deferred** (scope call: the harness
> carries no `data-*`/sqlx/sea-orm dependency, so the in-memory-DB helper waits
> for 6b).

### 6.1 Test slicing → partial-context construction

Spring's `@SpringBootTest` / `@WebMvcTest` / `@DataJpaTest` map to building a **partial
context** from the compile-time graph (the structural payoff of ADR-0003):

| Spring | rust-boot (`rust-boot-test`) | status |
|---|---|---|
| `@SpringBootTest` (full context) | `TestApp::new().toml(…).build()` → full `AppContext`; `TestServer`/`serve()` for the router | **shipped** |
| `@WebMvcTest` (web slice) | `TestApp::web_slice()` / `web_slice_to(&["OrderController"])` — prune to what the controllers inject **and** mount only those controllers; collaborators stubbed via `mockall` | **shipped** |
| `@DataJpaTest` (persistence slice) | build only the data boundary + a test DB (in-memory sqlx) | deferred (6b) |
| `@MockBean` | `TestApp::replace::<T>(Arc<T>)` / `replace_dyn::<dyn Tr + Send + Sync>(..)` | **shipped** |
| Cookie/session client | `TestRequest::cookie(name, value)` (accumulates) + `.csrf(token)` for the double-submit header (ADR-0022) | **shipped** |
| Testcontainers | the `testcontainers` crate for real Postgres/Redis in integration tests | not adopted (v1 tests use in-process sqlite) |

- **Mechanism (as shipped):** every `#[component]`/`#[config]`/`#[controller]` is
  discoverable through its `linkme` descriptor slice, so a slice is **computed**,
  not declared. The harness seeds from the selected controllers'
  `Injection::type_id`, walks the transitive closure of
  `ComponentDescriptor::deps` (TypeId identity — the same the validator uses),
  and excludes the rest via `ContextBuilder::exclude_id`. Config structs and the
  test's own registrations are never pruned: the first are declared inputs, the
  second were explicitly asked for.
- **Why pruning is safe:** exclusion happens *before* the existing
  duplicate/missing/cycle validation, so a sliced graph is still a *fully
  validated* graph — no second container, no unchecked path. Prune something a
  live component injects and startup fails naming the dependent; exclude a type
  nothing provides and it is `ContextError::UnknownExclusion`, because a typo'd
  slice must not pass tests that prove nothing.
- **Two tiers, both real:** (a) `mockall` + trait seams — zero magic,
  `#[mockall::automock]` + `replace_dyn`; (b) the descriptor-graph prune above.
  `#[web_slice]` attribute sugar over (b) remains deferred.
- **In-process serving:** `TestServer` runs the *real* layered router
  (`build_root_router_selecting`), so `ContextLayer` extraction/echo, controller
  validation and the RFC 7807 mapping are exercised with no socket, no port, and
  no readiness poll — replacing the bind-and-sleep pattern entirely.

---

## Open Questions

1. **Error enum shape** — one framework-wide `AppError` with user-extensible variants, or
   a per-crate error type converted at the layer? Affects `IntoResponse` and the mapping
   layer's API surface (`lld/03-rust-boot-web.md`). *Still open.*

Resolved since first draft:

- ~~`#[transactional]` soundness verdict~~ → **ADR-0009** (guard supported; macro body-rewrites, no ambient executor).
- ~~`DataAccess` boundary shape~~ → **ADR-0010** (owned `Tx`, `&mut` threading, no GAT).
- ~~Handler DI sugar depth~~ → **ADR-0011** (`Inject<T>` single-wrap, explicit marker, startup-time validation).
- ~~Actuator "beans" feasibility~~ → **ADR-0008** (introspection reads the `linkme` descriptor slice, not the instance map).
