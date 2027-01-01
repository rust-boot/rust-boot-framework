# Architecture: from `main` to a request

How `sample-rust-boot` is put together, why each piece lives where it does, and
what to copy into your own rust-boot project. It follows the actual call chain,
starting at the entry point.

> Companion docs: `README.md` (how to run it), `docs/hld/`, `docs/lld/`,
> `docs/decisions/`.

## 0. The shape in one sentence

A **thin binary** owns the process (`main.rs`), a **library** owns the
composition root (`lib.rs`), and everything else is a declarative module
(`#[component]`, `#[controller]`, `#[config]`, `#[pre_authorize]`) that the
framework discovers through link-time registration.

```
src/
├── main.rs          process boundary: observability, run_with, exit code
├── lib.rs           composition root: config → graph inputs → context → router
├── config.rs        #[config(prefix = "app")] + path resolution
├── model.rs         SeaORM entity + migration
├── service.rs       #[component] services, method-level authorization
├── controllers.rs   #[controller] routes, route-level authorization
├── dto.rs           validated request/response types
├── auth.rs          Keycloak claims → Principal over the framework verifier
├── analytics.rs     Kafka publisher + in-app "analytic event received" consumer
├── downstream.rs    outbound HTTP clients + context/bearer propagation
├── bootstrap.rs     lifecycle hook that runs the migration at startup
└── health.rs        actuator health indicators
```

The split is not cosmetic: `main.rs` cannot be tested, but `lib.rs` can. The
tests in `tests/` drive the same `app_router` the binary serves.

## 1. Entry point: `src/main.rs`

```rust
#[tokio::main]
async fn main() -> std::process::ExitCode {
    let _obs = rust_boot_observability::init(&ObservabilityConfig { .. })
        .expect("observability pipeline installs");

    match rust_boot_framework::run_with(sample_rust_boot::builder().await, serve).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => { eprintln!("fatal: {e}"); std::process::ExitCode::FAILURE }
    }
}
```

Four things matter here:

1. **Observability is installed first, and the guard lives to the end.** `_obs`
   is not dropped early; dropping it at the end of `main` flushes the OTLP
   pipeline. The sample builds its `ObservabilityConfig` inline today
   (`service_name`, `log_filter`); `RUST_LOG` still wins inside `init`.
2. **`builder().await` returns a `ContextBuilder`, not a context.** It is async
   because it opens SQLite and reads the mTLS certificates. Nothing is built or
   started yet.
3. **`run_with` is the framework's bootstrap loop** (`rust-boot-core/src/app.rs`):
   `build()` → `start()` → run the body racing Ctrl-C → `stop()`.
   ```rust
   let ctx = Arc::new(builder.build()?);   // validates the graph
   ctx.start().await?;                    // lifecycle hooks (migration)
   tokio::select! { _ = body(ctx.clone()) => {} _ = ctrl_c() => {} }
   ctx.stop().await?;                     // reverse order
   ```
   So startup failures (bad config, missing dependency, failed migration) come
   back as `Err` and become a non-zero exit code; the body is only entered once
   the graph is started.
4. **`serve(ctx)` is the application's "running" body**:
   seed demo data, build the router, read the port, bind, `axum::serve`.
   When Ctrl-C fires, the `serve` future is dropped and `run_with` runs
   `ctx.stop()`.

Spring analogy: `main` ≈ `SpringApplication.run`, `run_with` ≈ the context
refresh + shutdown hook, and `serve` ≈ the embedded web server plus a
`CommandLineRunner` (the seed).

## 2. Composition root: `src/lib.rs`

`lib.rs` is the only place that knows how the pieces fit together. It exposes
seven entry points:

| Function | Used by | Purpose |
| --- | --- | --- |
| `config()` / `config_overlaying(toml)` | binary, tests | merge `application.yml` (+ optional test overlay) |
| `builder()` | `main.rs` | `builder_with(config())` |
| `builder_with(config)` | tests | bind `app.*`, construct the Keycloak verifier, delegate |
| `builder_with_auth(config, auth)` | tests | inject an HMAC authenticator instead of live JWKS |
| `app_router(ctx)` | binary, tests | compose API + actuator + CORS |
| `seed(ctx)` | binary, tests | idempotent demo rows after startup |
| `started_context_with(config, auth)` | tests | build + start the graph without serving |

### 2.1 The builder chain

```
builder()
└─ builder_with(config())          // extract app.*, build authenticator
   └─ builder_with_auth(config, auth)
      ├─ pin_registrations()       // force linkme object files to be linked
      ├─ SeaOrm::connect(...)      // runtime leaf: the pool
      ├─ SeaMigrator::new(...)     // runtime leaf behind dyn DataMigrator
      ├─ secrets_and_tls_overrides(&config) // SecretManager (FilesSource) → TLS paths
      ├─ build_named_clients(&config, &tls_overrides) // HttpClients registry
      └─ AppContext::builder()
            .config(config)
            .register(db)
            .register(authenticator)
            .register(AppInfo JSON)
            .register_dyn::<dyn DataMigrator + Send + Sync>(migrator)
            .register_dyn::<dyn SecretManager + Send + Sync>(secrets)
            .register(HttpClients)
```

The downstream clients are the `http-client` starter's shape: `build_named_clients`
builds them from `http-client.*` (defaults, named clients, base URLs, transport
settings). In `application.yml`, the three TLS path fields for `downstream-mtls`
are `{ secret-ref: "client-cert" }`, `{ secret-ref: "client-key" }` and
`{ secret-ref: "ca-cert" }`. `resolve_tls_secret_refs` resolves those references
through `rust-boot-secrets` (`secrets.provider: files`, `secrets.files.root-path:
secrets`, files `client-cert`, `client-key`, `ca-cert`) into `NamedClientTlsPaths`.
Because the application registers the `HttpClients` registry, the
`http-client-named` auto-configuration module backs off (ADR-0019), and registering
the manager makes the `secrets` auto-configuration module back off too (ADR-0030).
The actual PEM bytes are still read from the resolved paths by `build_named_clients`
and are never config or secret values.

The `cache` starter is the same shape: `cache.*` selects a provider (the
in-memory `simple` default, or `moka`/`redis`/`valkey` when the matching Cargo
feature is compiled in) and the autoconfigure module registers one
`dyn CacheManager` singleton. `ItemService` injects it and uses
`#[cacheable]` for by-id/list reads, `#[cache_put]` for the updated row, and
`#[cache_evict]` (key or `all_entries`) on writes. Cache attributes sit
**above** `#[pre_authorize]`, so the authorization guard wraps the cached body
and a cache hit can never skip it (ADR-0029).

The important distinction:

- **Discovered by macros**: `#[config]` structs, `#[component]` types,
  `#[controller]` routes, health indicators. Their descriptors sit in linkme
  slices and are collected by the linker.
- **Registered by hand**: values that only exist at runtime and cannot be
  constructed by the macro system from `Arc<OtherComponent>` parameters alone:
  the database pool, the trait-object migrator, the reqwest clients, the
  authenticator instance, actuator metadata.

`ContextBuilder::build()` then validates the graph (every dependency present,
no duplicates/cycles) before anything serves; `ctx.start()` runs lifecycle
components in order (here: the database migration).

### 2.2 `pin_registrations()` — why it exists

Linkme entries live in static sections, and a linker may drop an object file
nobody references. `pin_registrations()` calls each module's `pin()`, which
black-boxes the `TypeId` of every registered type:

```rust
pub fn pin_registrations() {
    config::pin(); controllers::pin(); health::pin();
    bootstrap::pin(); service::pin();
}
```

Copy this pattern into any app split across a library and a binary: without it
you can boot with silently missing controllers or health probes (LLD-02 §2.4).

### 2.3 `app_router(ctx)` — one function, two security policies

```rust
let api = rust_boot_web::build_root_router(ctx.clone())?
    .route_layer(require_authenticated_layer);      // all /api routes

let actuator = rust_boot_actuator::router(ctx)
    .layer(from_fn_with_state(auth, protect_actuator)); // health/info public

let app = Router::new().merge(api).nest("/actuator", actuator);
rust_boot_web::harden_router(app, ctx.config())?      // outermost
```

- `build_root_router` assembles every `CONTROLLERS` entry, validates each
  `Inject<T>` edge against the registry, and adds the framework layers
  (`ContextLayer` for request-context propagation and correlation echo,
  `ProblemLayer` for RFC 7807 normalization).
- `route_layer` is deliberate: unmatched paths stay **404**, not 401.
- The actuator is mounted separately because it has a different policy:
  `/actuator/health*` and `/info` are public, everything else needs a token.
  `protect_actuator` mirrors `require_authenticated` for that subset.
- CORS and security headers are declarative: `harden_router` reads
  `security.cors.*` / `security.headers.*` and must be applied **last**, so it
  wraps every layer (401s carry the headers, preflights are answered before
  authentication) and the actuator. The old hand-written `CorsLayer` in
  `lib.rs` is gone.

### 2.4 `seed(ctx)` and `started_context_with(...)`

`seed` is app concern, not a framework hook: after `ctx.start()` has run the
migration, it checks whether rows exist and inserts three demo items. It is the
`CommandLineRunner`/`DataSeeder` analogue.

`started_context_with(config, auth)` is the test composition root: build,
`start()`, return `Arc<AppContext>`. Tests then call `seed`, `app_router`, and
serve in-process. Same graph, same middleware, no Keycloak and no socket.

## 3. Declarative building blocks

### 3.1 Configuration: `src/config.rs`

```rust
#[config(prefix = "app")]
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub security: SecurityConfig,
    pub downstream: DownstreamConfig,
}
```

- `#[config]` registers the struct as a config component: it is bound from the
  `app` subtree and injectable as `Arc<AppConfig>` (config components are built
  before regular components).
- Nested structs are plain serde types with `#[serde(default)]`; only the
  outermost struct needs the macro.
- Framework-owned sections are separate config components: `context`
  (`ContextConfig`, core), `data` (`DataConfig`), `observability`
  (`ObservabilityConfig`), and the web hardening sections `security.headers` /
  `security.cors` (`rust-boot-web`). The sample only binds `app.*` itself.

`config_dir()` anchors relative files at `CARGO_MANIFEST_DIR` locally or
`APP_CONFIG_DIR` in Docker; `resolve_path` uses it for certs. `database_url()`
in `lib.rs` does the same for a relative SQLite URL, so `cargo run` from the
workspace root still writes the DB beside the sample.

Precedence, from `ConfigBuilder::build`: CLI args > process env > profile files
> base files > programmatic extras > serde defaults. Env uses the `RUST_BOOT_`
prefix and `__` nesting.

### 3.2 Services: `src/service.rs`

```rust
#[component]
impl ItemService {
    pub fn new(db: Arc<DatabaseConnection>) -> Self { .. }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn find_all(&self) -> Result<Vec<items::Model>, AppError> { .. }
}
```

- `#[component]` turns the inherent impl into a singleton registration; `new`
  is constructor injection and may only take `Arc<T>` of other components,
  config structs, or registered trait objects.
- `#[pre_authorize]` on a method is a **body rewrite**, not a proxy: it reads
  the request-local `Principal` (401 if absent) and applies the same
  `Requirement` DSL as a route guard (403 if the grant is missing). It runs for
  every caller, including internal ones that never touch the web layer.
- `DownstreamService` follows the same pattern around `Arc<HttpClients>`: a
  downstream is `clients.get("downstream-jwt")` → `client.get("/api/messages")`,
  and propagation runs inside `Outbound::send`.

### 3.3 Controllers: `src/controllers.rs`

```rust
#[controller("/api/items")]
impl ItemController {
    #[get("/{id}")]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    async fn get(id: Path<i64>, svc: Inject<ItemService>)
        -> Result<Json<ItemResponse>, AppError> { .. }
}
```

- `#[controller]` collects the `#[get]`/`#[post]`/… methods into axum routes and
  registers a `ControllerDescriptor` in the linkme slice.
- Handler parameters are extractors, in any order except that a body extractor
  (`Json`) must be last: `Inject<T>` (hydrated from the context by a router
  layer), `Path<T>`, `Validated<Json<T>>`, `Principal`, `CurrentUser`.
- `#[pre_authorize]` here is consumed by `#[controller]` and becomes a
  per-route `route_layer(authorize)`; it runs before body extraction.
- Return `Result<Json<T>, AppError>`; `AppError` maps to RFC 7807 problem JSON
  (400 validation, 401, 403, 404, 500, 502).
- `MeController::me` is the only handler that takes `Principal` and reads its
  `claims()`: authorization is already covered elsewhere, it needs identity
  data to render. That is the `@AuthenticationPrincipal` analogue. It no longer
  re-decodes the token.
- `failed(handler, error)` logs at ERROR and passes the `AppError` through.

### 3.4 Authentication adapter: `src/auth.rs`

`KeycloakAuthenticator` implements the framework's `Authenticator` trait, but it
does not do crypto itself:

1. It delegates signature/`exp`/`iss` verification to
   `rust_boot_security::jwt::JwtAuthenticator`.
2. It binds the verified token to this service: `azp` must equal the configured
   client (`acme-web`) and `typ` must be `Bearer`, which rejects ID tokens.
   `aud` is not checked because Keycloak access tokens commonly carry
   `aud: account` regardless of the requesting client.
3. It reads the verifier's `claims` (including Keycloak's nested
   `realm_access.roles`) — no second decode.
4. It maps `realm_access.roles` into `Role`s, copies the verifier's claims, and
   builds `Principal::new(subject, roles, authorities).with_claims(claims)`.

This is the extension seam: the framework verifier requires a flat roles claim;
Keycloak nests it. A custom `Authenticator` adapts the claims without
re-implementing JWT verification. `as_authenticator` upcasts the concrete
`Arc<KeycloakAuthenticator>` to `Arc<dyn Authenticator>` for middleware state.

### 3.5 Startup migration: `src/bootstrap.rs`

```rust
#[component(lifecycle)]
impl DbBootstrap {
    pub fn new(migrator: Arc<dyn DataMigrator + Send + Sync>, cfg: Arc<DataConfig>) -> Self { .. }
}
impl Lifecycle for DbBootstrap {
    async fn start(&self) -> Result<(), LifecycleError> { self.inner.start().await }
}
```

`#[component(lifecycle)]` registers the type as a component *and* as
`dyn Lifecycle`; `ctx.start()` calls it before `serve` runs. Whether the
migration actually runs is `data.migrate_on_start` (true in `application.yml`).
This is the Flyway/Liquibase analogue.

### 3.6 Health: `src/health.rs`

Two `HealthIndicator`s (`db` readiness = `SELECT 1`, `alive` liveness) are
registered directly into `HEALTH_INDICATORS` with a linkme attribute, not as
components. `pin()` keeps their object files linked. The actuator router reads
the same slice, so `/actuator/health` reports the SQLite probe with no extra
wiring.

### 3.7 Data: `src/model.rs`

One SeaORM entity (`items`) plus one `MigrationTrait` (`create_items`) and a
`MigratorTrait`. The migration creates the table from the entity
(`Schema::create_table_from_entity`), so the entity is the single schema source.
The migrator is registered as a trait object in `builder_with_auth`, which is
what `DbBootstrap::new` injects.

### 3.8 Downstream clients: `src/service.rs` + `src/lib.rs`

Two framework clients are built once at startup in the `HttpClients` registry:
plain HTTP (`downstream-jwt`) and mTLS (`downstream-mtls`). The mTLS client's
client cert, client key and CA fields are `{ secret-ref: … }` entries in
`application.yml`; `resolve_tls_secret_refs` resolves them through
`rust-boot-secrets` (FileSource) and the paths are passed as `NamedClientTlsPaths`
to `build_named_clients`; the PEM bytes are read from those paths at startup. Per
request:

```rust
let context = current_context();                 // set by the web ContextLayer
let propagator = DefaultPropagator::with_policy(policy.clone());
propagator.inject(&context, &mut carrier);        // correlation, trace, whitelisted attrs
if propagator.allows_authorization_to(&host) {
    propagator.inject_authorization(&context, &mut carrier); // bearer only if allowed
}
```

The bearer relay is therefore configuration (`context.propagation.authorization
.enabled` + `allowed-hosts`), not code. Propagation runs inside
`Outbound::send`; the sample only obtains a named `HttpClient` from `HttpClients`.

### 3.9 DTOs: `src/dto.rs`

`ItemRequest` derives `Deserialize + Validate` (`name` custom non-blank/max 120,
optional `description` max 512, non-negative `quantity`). The `Validated<Json<_>>`
extractor turns failures into a typed 400. `ItemResponse` is camelCase for the
React UI and converts `From<items::Model>`.

## 4. Request lifecycle

Outer to inner for an `/api/**` call:

```
TCP accept (axum::serve)
└─ CORS layer
   └─ route match ─────────────────────────────── no match → 404
      └─ require_authenticated (route layer) ──── bad/missing token → 401
         ├─ Authenticator::authenticate → Principal
         ├─ extensions.insert(Principal)
         └─ with_principal(Principal, next)       request-local scope
            └─ ContextLayer                     RequestContext task-local
               └─ ProblemLayer                  normalize non-problem errors
                  └─ #[pre_authorize] guard ── missing principal → 401
                     │                          missing grant → 403
                     └─ extractors
                        ├─ Inject<T>            from router Extension layers
                        ├─ Path<T>
                        ├─ Validated<Json<T>>   invalid → 400
                        ├─ Principal            /api/me only (reads claims())
                        └─ handler
                           └─ service method #[pre_authorize] → 401/403
                              └─ SeaORM / downstream
                                 └─ Result<Json<T>, AppError>
                                    └─ problem+json response
```

The actuator path differs after CORS: `protect_actuator` lets `health`/`info`
through, otherwise authenticates, inserts the principal and scopes it, then
serves the actuator route.

Two invariants are worth remembering:

- **Authentication (401) and authorization (403) never mix.** The middleware
  proves *who*; the guards decide *what*. A valid token with the wrong role is
  always 403, a missing/invalid token is always 401.
- **The principal exists in two request-local forms**: request extensions (for
  extractors and route guards) and a task-local (for method guards and services
  that read identity without a parameter). Both are request-scoped; neither is
  propagated outbound. The explicit `Principal` extractor remains available
  when a handler needs identity itself.

## 5. Applying this to your own project

### Step 1 — split library and binary

```
my-app/
├── src/lib.rs      // composition root, testable
├── src/main.rs     // thin process boundary
└── tests/app.rs    // drives the real router
```

`main.rs` should contain only observability, `run_with`, `serve`, and exit-code
mapping. Everything the tests need lives in the library.

### Step 2 — declare typed config

```rust
#[config(prefix = "app")]
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct AppConfig { pub server: ServerConfig, pub database: DatabaseConfig }
```

Put framework-owned knobs in their own sections (`context`, `data`,
`observability`) and app knobs under your prefix. Environment overrides then
come for free: `RUST_BOOT_APP__DATABASE__URL=…`.

### Step 3 — write the domain + migration

SeaORM entity, one migration, one `MigratorTrait`. Register the migrator as
`Arc<dyn Migrator + Send + Sync>` in the builder.

### Step 4 — make services components

```rust
#[component]
impl OrderService {
    pub fn new(repo: Arc<OrderRepo>) -> Self { .. }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn find_all(&self) -> Result<Vec<Order>, AppError> { .. }
}
```

Constructor injection only. Put business rules and method-level authorization
here; keep handlers thin.

### Step 5 — make controllers declarative

```rust
#[controller("/api/orders")]
impl OrderController {
    #[get("")]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    async fn list(svc: Inject<OrderService>) -> Result<Json<Vec<OrderDto>>, AppError> {
        Ok(Json(svc.find_all().await?.into_iter().map(Into::into).collect()))
    }
}
```

Take `Principal` only when the handler renders identity.

### Step 6 — build the graph in one function

```rust
pub async fn builder() -> ContextBuilder {
    pin_registrations();                       // if you split lib/bin
    AppContext::builder()
        .config(config())
        .register(Arc::new(connect_db().await)) // runtime leaves
        .register(Arc::new(build_auth()))
        // #[component]s and #[config]s are discovered automatically
}
```

Return the builder; let `run_with` (or the test) call `build()` and `start()`.

### Step 7 — compose the router with explicit policies

```rust
pub fn app_router(ctx: Arc<AppContext>) -> Result<Router<()>, WebError> {
    let api = build_root_router(ctx.clone())?
        .route_layer(auth_layer);              // /api only
    let actuator = rust_boot_actuator::router(ctx)
        .layer(public_probe_bypass);           // health/info public
    Ok(Router::new().merge(api).nest("/actuator", actuator))
}
```

### Step 8 — own the process in `main.rs`

```rust
#[tokio::main]
async fn main() -> std::process::ExitCode {
    let _obs = rust_boot_observability::init(&obs_config())
        .expect("observability installs");
    match rust_boot_framework::run_with(my_app::builder().await, my_app::serve).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => { eprintln!("fatal: {e}"); std::process::ExitCode::FAILURE }
    }
}
```

### Step 9 — test through the production router

```rust
let ctx = started_context_with(config_overlaying("[app.database]\nurl = \"sqlite::memory:\""),
                               Some(test_authenticator())).await;
seed(&ctx).await.unwrap();
let server = TestServer::from_app(ctx.clone(), app_router(ctx).unwrap());

assert_eq!(server.get("/api/orders").send().await.status_code(), 401);
assert_eq!(server.get("/api/orders").bearer(&token(&["acme-user"])).send().await.status_code(), 200);
```

Inject an HMAC/JWKS-less authenticator for tests instead of depending on a
running identity provider, and overlay only the config values each test needs.

## 6. File responsibility map

| File | Responsibility | Spring analogue |
| --- | --- | --- |
| `main.rs` | process boundary, observability, `run_with`, exit code | `SpringApplication.run` |
| `lib.rs` | composition root: config, graph inputs, router, seed, test entry | `@SpringBootApplication`, `SecurityFilterChain`, `WebMvcConfigurer`, seeder |
| `config.rs` | typed `app.*` configuration + path anchoring | `@ConfigurationProperties` |
| `auth.rs` | Keycloak claims → `Principal` over the framework verifier | resource-server `JwtAuthenticationConverter` |
| `controllers.rs` | HTTP routes, extractors, route guards | `@RestController` |
| `service.rs` | business logic, method guards | `@Service` + `@PreAuthorize` |
| `downstream.rs` | outbound clients, bearer allow-list, mTLS identity | `RestClient`/`WebClient` config |
| `dto.rs` | validated input, serialized output | records + `@Valid` |
| `model.rs` | SeaORM entity + migration | `@Entity` + Flyway migration |
| `bootstrap.rs` | startup migration lifecycle | Flyway/Liquibase auto-run |
| `health.rs` | readiness/liveness probes | `HealthIndicator` |

## 7. Rules of thumb

- **One composition root.** Only `lib.rs` knows the whole graph; modules never
  construct each other.
- **Thin `main`.** No business logic, no router building, no seeding in the
  binary.
- **Static graph via macros, runtime values via registration.** `#[component]`
  for what the compiler can see; `.register(...)` for pools, clients, trait
  objects, and authenticated seams.
- **Constructor injection only.** If a service needs something, it is a `new`
  parameter.
- **Config is data.** Typed structs with defaults; no `std::env::var` scattered
  through business code (the sample only reads `APP_CONFIG_DIR` to locate files).
- **Guard at the edge, re-check in the service.** Route guards stop the request
  early; method guards protect internal callers too.
- **401 vs 403 is structural.** `AuthError` can only be 401; role guards can
  only be 403.
- **Take identity only where you need it.** `Principal` is an extractor for
  `/api/me`, not a pass-through parameter.
- **Test through the production router.** The harness should mount the same
  controllers, layers, and actuator split as `main`.
- **Pin your registrations.** A library/binary split needs `pin_registrations()`
  or the linker may silently drop linkme entries.
