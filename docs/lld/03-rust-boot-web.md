# LLD — rust-boot-web

**Purpose:** Specify the web layer as a *conventions layer over* axum + tower + tokio (ADR-0005): controller → router codegen, the DI injection seam (`Inject<T>`), the middleware/layer stack, `ContextLayer`, and centralized error mapping to RFC 7807 `ProblemDetail`.

**Feeds from:** HLD-01 §5–6, HLD-03 §1–2, HLD-04 §4, ADR-0005/0006/0011.

**Feeds into:** `lld/01` (consumes `AppContext` + `RequestContext`), `lld/05` (actuator reuses the same router/layer assembly), `lld/07` (outbound mirror of the propagation), `lld/06` (mapping table).

---

## 0. Reconciliation — TypeId-only DI + ADR-0019 (Increment 5, 2026-11-23)

This LLD predates the TypeId-only DI refactor (`cb0bfa7`) and the ADR-0019
trait-object seam. The code blocks below use `ctx.get::<T>(type_name::<T>())`
and `injected: &[&str]`, which no longer match reality. The implemented shape
is:

- **No name arg.** `AppContext::get::<T>()` (`rust-boot-core/src/registry.rs`) —
  components are keyed by `TypeId`, not `(TypeId, name)`.
- **Trait objects resolve separately.** `AppContext::get_dyn::<dyn Trait + Send + Sync>()`
  (ADR-0019) reads the disjoint `dyn_map`.
- **Controller validation is `TypeId`-based presence, not string compare.**
  `ControllerDescriptor::injected` becomes `&[Injection]` of compile-time
  `fn(&AppContext) -> bool` probes (see §1.1).
- **One extractor for both.** `Inject<T: ?Sized>` covers `Inject<Concrete>` and
  `Inject<dyn Trait + Send + Sync>` (`Extensions::get::<Arc<T>>()` keys
  correctly for both). See §2.
- **`with_context` is an `async fn` taking a `Future`,** not a closure
  (`rust-boot-core/src/context/task_local.rs`). See §4.
- **v1 layer stack is minimal.** There is **no** `AuthLayer` middleware —
  Increment 9 shipped the **extractor** model (`rust-boot-security`
  `RequireAuth`/`CurrentUser` are `FromRequestParts` run during handler
  argument resolution), which HLD-01 N5 blesses as covering the real need
  ("middleware + extractors"); a dedicated auth middleware would reopen the
  out-of-scope method-security question. `CorsLayer` default is still open.
  OTel span `.instrument()` **shipped in Increment 8**: `ContextLayer` opens
  the canonical `http_request` span under the optional `otel` feature
  (enabled by the umbrella `web` feature); there is no separate `TraceLayer`
  — see `lld/08`. (`rust-boot-observability` is `rust-boot-web`'s optional
  `otel` dependency since Increment 8; `rust-boot-security` is not a web
  dependency at all — its extractors plug into handlers, and security does
  depend on web for the shared `AppError` rejection type.)

Sections 1–4 are kept below for the target design but were corrected in place to
the above shape.

---

## 1. `#[controller]` → axum `Router` assembly

```rust
// input:
#[controller("/orders")]
impl OrderController {
    #[get("/{id}")]
    async fn get(id: Path<u64>, svc: Inject<OrderService>) -> Result<Json<Order>, AppError> { .. }

    #[post("")]
    async fn create(body: Json<OrderReq>, svc: Inject<OrderService>) -> Result<Json<Order>, AppError> { .. }
}
```

```rust
// — expansion (conceptually) —
struct OrderControllerRoutes;                       // generated route-table type (unit struct marker)

impl OrderControllerRoutes {
    fn router(ctx: &AppContext) -> axum::Router<AppState> {
        axum::Router::new()
            .route("/orders/{id}", axum::routing::get(OrderController::get))
            .route("/orders",     axum::routing::post(OrderController::create))
            // DI hydration — one Extension<Arc<T>> per injected type (ADR-0011 §Decision.1).
            // TypeId-only: `get::<T>()` (no name arg). A `dyn Trait + Send + Sync`
            // dep would instead hydrate via `ctx.get_dyn::<dyn Trait + Send + Sync>()`.
            .layer(axum::Extension(ctx.get::<OrderService>().unwrap()))
    }
}

#[::rust_boot_web::__private::linkme::distributed_slice(rust_boot_web::CONTROLLERS)]
#[linkme(crate = ::rust_boot_web::__private::linkme)]   // macro path contract (ADR-0007, web-owned)
static __ORDER_CONTROLLER: ControllerDescriptor = ControllerDescriptor::new(
    "OrderController",
    &[Injection {
        display: || std::any::type_name::<OrderService>(),
        present: |ctx| ctx.get::<OrderService>().is_some(),   // TypeId presence probe
    }],                                                       // STARTUP validation (ADR-0011 §Decision.3)
    OrderControllerRoutes::router,
);
```

### 1.1 `CONTROLLERS` slice + `ControllerDescriptor` (lives in `rust-boot-web`, not core)

```rust
// rust-boot-web/src/router.rs
use rust_boot_core::AppContext;

pub type RouterBuildFn = fn(&AppContext) -> axum::Router<AppState>;

#[linkme::distributed_slice] pub static CONTROLLERS: [ControllerDescriptor];

/// A compile-time presence probe for one injected component (TypeId-only,
/// ADR-0008/0019). `present` calls `ctx.get::<T>()` for a concrete component or
/// `ctx.get_dyn::<dyn Trait + Send + Sync>()` for a trait object. Const-
/// constructible fn-ptrs only, matching the `ComponentDescriptor` pattern.
pub struct Injection {
    pub display: fn() -> &'static str,     // diagnostics: "OrderService" / "dyn Repo + Send + Sync"
    pub present: fn(&AppContext) -> bool,  // startup fail-fast check (ADR-0011 §Decision.3)
}

pub struct ControllerDescriptor {
    pub name: &'static str,
    pub injected: &'static [Injection],   // replaced the pre-Option 3 `&[&str]` type-name list
    pub build_router: RouterBuildFn,
}

impl ControllerDescriptor {
    pub const fn new(name: &'static str, injected: &'static [Injection], build_router: RouterBuildFn) -> Self {
        Self { name, injected, build_router }
    }
}
```

Route-table merge (HLD-03 §1.3): every controller's `router(ctx)` is folded into one root `Router`, plus any hand-written `axum::Router` escape hatch.

```rust
// rust-boot-web/src/router.rs
pub fn assemble_router(ctx: &AppContext, extra: Option<axum::Router<AppState>>) -> axum::Router<AppState> {
    let mut root = extra.unwrap_or_default();
    for c in sorted_controllers() {                 // CONTROLLERS, sorted by name (determinism)
        root = root.merge(c.build_router(ctx));
    }
    root
}
```

### 1.2 Method-attribute mapping

| Spring | rust-boot attribute |
|---|---|
| `@RequestMapping` / `@GetMapping` | `#[controller(prefix)]` + `#[get]` |
| `@PostMapping` / `@PutMapping` / `@DeleteMapping` / `@PatchMapping` | `#[post]` / `#[put]` / `#[delete]` / `#[patch]` |
| `@PathVariable` | `Path<T>` |
| `@RequestParam` | `Query<T>` |
| `@RequestBody` | `Json<T>` / `Form<T>` (serde) |
| `@RequestHeader` | `HeaderMap` / `TypedHeader` |
| `@ResponseBody` + Jackson | `IntoResponse` + `Json<T>` (serde) |
| View/template resolution | out of scope v1 (JSON-first) |

---

## 2. `Inject<T>` — the DI injection seam (ADR-0011)

`Inject<T>` is a single-wrap `FromRequestParts` extractor reading `Arc<T>` from request extensions, hydrated by the per-controller `Extension<Arc<T>>` layers generated in §1. No nested injection, no bare-type inference. It is generic over `T: ?Sized`, so **one impl serves both** `Inject<Concrete>` and `Inject<dyn Trait + Send + Sync>` (ADR-0019): `Extensions` keys on `TypeId::of::<Arc<T>>()`, which is distinct for a concrete type and its trait object.

```rust
// rust-boot-web/src/extract.rs

pub struct Inject<T: ?Sized>(pub Arc<T>);

#[derive(Debug, thiserror::Error)]
pub enum InjectRejection {
    #[error("component `{0}` is not registered (startup validation should have caught this)")]
    Missing(&'static str),
}

impl<T, S> axum::extract::FromRequestParts<S> for Inject<T>
where
    T: ?Sized + Send + Sync + 'static,   // ?Sized → also serves Arc<dyn Trait + Send + Sync> (ADR-0019)
    S: Send + Sync,
{
    type Rejection = InjectRejection;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, _s: &S) -> Result<Self, Self::Rejection> {
        match parts.extensions.get::<Arc<T>>() {
            Some(arc) => Ok(Inject(arc.clone())),
            None => Err(InjectRejection::Missing(std::any::type_name::<T>())),
        }
    }
}
```

`#[inject]` sugar (ADR-0011 §Decision.1) rewrites the parameter type only:

```rust
// before
async fn get(#[inject] svc: OrderService) -> .. { }
// after (macro rewrites the type; standard extractors pass through untouched)
async fn get(svc: Inject<OrderService>) -> .. { }
```

Startup-time validation (ADR-0011 §Decision.3, corrects HLD-03's "fails to build"). **TypeId-based presence, not string compare** — the pre-Option 3 draft matched `&[type_name]` against a `BTreeSet<&str>`; that string drift was unsafe across `use` aliases. The macro emits an `Injection { present }` probe per `Inject<T>` edge:

```rust
// rust-boot-web/src/router.rs — run before serving (via build_root_router)
pub fn validate_controllers(ctx: &AppContext) -> Result<(), WebError> {
    for c in CONTROLLERS.iter() {
        for inj in c.injected {
            if !(inj.present)(ctx) {   // ctx.get::<T>() or ctx.get_dyn::<dyn Trait>() is_some()
                return Err(WebError::UnregisteredInjection {
                    controller: c.name,
                    component: (inj.display)(),
                });
            }
        }
    }
    Ok(())
}
```

---

## 3. Middleware / layer stack

Spring filters/interceptors/advice collapse into **tower layers** (HLD-03 §2). Ordered outer → inner:

```
Request
  → ContextLayer            (ADR-0006 §4: extract headers → RequestContext → task-local + span)
  → TraceLayer              (tower-http trace; reads context to attach correlation fields)
  → CorsLayer               (tower-http CORS)
  → CsrfLayer               (rust-boot-security: double-submit for cookie auth, ADR-0022)
  → AuthLayer               (rust-boot-security: JWT or session authentication + authorization, ADR-0020/0022)
  → ErrorMappingLayer       (AppError / panic → HTTP + ProblemDetail)
  → Router                  (assemble_router)
Response
```

> **Increment 5 scope:** only `ContextLayer` (correlation-only) → `Router` shipped then. **Increment 8 added** OTel span creation + `.instrument()` + trace-id bridging to `ContextLayer` under its `otel` feature (no separate `TraceLayer`; see `lld/08` §1). **Increment 9 shipped the security surface as extractors** (`RequireAuth`/`CurrentUser` in `rust-boot-security`), **not** the `AuthLayer` middleware sketched in the target stack above — HLD-01 N5 bounds the need to "middleware + extractors" and the extractors are sufficient, so `AuthLayer` is deliberately unbuilt. Still open: `CorsLayer` default undecided (§7); `ErrorMapping` is handled per-handler via `AppError: IntoResponse` in v1 (a tower `ErrorMappingLayer` wrapper is a later refinement). **Shipped 2026-12-23 (ADR-0025):** a `RequestTimeoutLayer` joins between `ContextLayer` and `ProblemLayer` when `server.request-timeout-ms` is configured (§10).

```rust
// rust-boot-web/src/lib.rs — canonical target stack (auth/observability land in
// increments 8/9). Increment 5 ships the MINIMAL stack: ContextLayer + Router,
// with ErrorMapping as the handler's `IntoResponse` (no AuthLayer/CorsLayer/
// TraceLayer yet). build_root_router validates controller DI edges first
// (ADR-0011 §Decision.3), then folds + layers the router.
pub fn build_root_router(ctx: &Arc<AppContext>) -> Result<axum::Router, WebError> {
    validate_controllers(ctx)?;                                  // fail fast, ADR-0011 §3
    let state = AppState { ctx: Arc::clone(ctx) };
    Ok(assemble_router(ctx, None)
        .layer(ContextLayer::new(DefaultPropagator::new()))      // correlation-only (ADR-0006 §4)
        .with_state(state))
}

#[derive(Clone)]
pub struct AppState { pub ctx: Arc<AppContext> }
```

---

## 4. `ContextLayer` — incoming header extraction (ADR-0006 §4)

```rust
// rust-boot-web/src/context_layer.rs
use rust_boot_core::context::{DefaultPropagator, with_context, ContextCarrier};

/// Inbound HTTP binding for the protocol-agnostic carrier (ADR-0016: core has
/// no `http` dep — the HeaderMap↔ContextCarrier adapter lives here).
pub struct HeaderMapCarrier<'a>(pub &'a axum::http::HeaderMap);
impl ContextCarrier for HeaderMapCarrier<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|v| v.to_str().ok())
    }
    fn set(&mut self, _key: &str, _value: String) { /* outbound; inbound is read-only */ }
}

#[derive(Clone)]
pub struct ContextLayer {
    propagator: DefaultPropagator,    // correlation source + caps (ADR-0012 defaults)
}

impl ContextLayer {
    pub fn new(propagator: DefaultPropagator) -> Self { Self { propagator } }
}

impl<S> tower::Layer<S> for ContextLayer {
    type Service = ContextService<S>;
    fn layer(&self, inner: S) -> Self::Service { ContextService { inner, propagator: self.propagator.clone() } }
}

impl<S> tower::Service<axum::http::Request<axum::body::Body>> for ContextService<S>
where S: tower::Service<axum::http::Request<axum::body::Body>> + Clone + Send + 'static,
      S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, S::Error>> + Send>>;

    fn call(&mut self, req: axum::http::Request<axum::body::Body>) -> Self::Future {
        // Increment 5 (correlation-only): extract correlation id per
        // CorrelationSource or mint UUIDv4 (ADR-0012). traceparent→span and
        // authorization→SecurityContext are DEFERRED (increments 8 / 9).
        let (head, body) = req.into_parts();
        let rc = std::sync::Arc::new(
            self.propagator.extract(&HeaderMapCarrier(&head.headers))
                .expect("extract is infallible with defaults (mints a correlation id)"),
        );
        let inner = self.inner.clone();
        Box::pin(async move {
            // with_context is an async fn taking a FUTURE (not a closure):
            //   context/task_local.rs:33 — pub async fn with_context<F>(ctx, fut) -> F::Output
            let fut = inner.oneshot(axum::http::Request::from_parts(head, body));
            let resp = with_context(rc, fut).await;
            // (echo correlation id on the response when policy.correlation.echo — impl detail)
            resp
        })
    }
}
```

`RequestContext` is immutable after creation; an optional `echo` writes the correlation id back on the response (ADR-0012).

---

## 5. Error mapping → RFC 7807 `ProblemDetail`

Handlers return `Result<T, AppError>`; a mapping layer converts variants to status + `ProblemDetail`. `anyhow` stays internal; panics map to 500 via a catch-unwind layer as a safety net only (HLD-03 §2.1).

```rust
// rust-boot-web/src/error.rs

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("resource not found: {resource}")]
    NotFound { resource: &'static str, detail: Option<String> },

    #[error("validation failed")]
    Validation { errors: Vec<FieldError> },

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("unauthorized")]
    Unauthorized,

    #[error("forbidden")]
    Forbidden,

    #[error("upstream dependency failed: {0}")]
    Upstream(String),

    #[error("internal error")]
    Internal(#[from] anyhow::Error),          // opaque; message sanitized before exposure
}

#[derive(Debug, serde::Serialize)]
pub struct ProblemDetail {
    #[serde(rename = "type")] pub kind: &'static str,
    pub title: &'static str,
    pub status: u16,
    pub detail: Option<String>,
    pub instance: Option<String>,
}

impl AppError {
    pub fn status(&self) -> axum::http::StatusCode;
    pub fn to_problem_detail(&self) -> ProblemDetail;   // sanitized; secrets never included
}

impl axum::response::IntoResponse for AppError {
    fn into_response(self) -> axum::response::Response {
        let pd = self.to_problem_detail();
        (axum::http::StatusCode::from_u16(pd.status).unwrap_or_default(),
         axum::Json(pd)).into_response()
    }
}
```

| AppError variant | status | ProblemDetail title |
|---|---|---|
| `NotFound` | 404 | "Not Found" |
| `Validation` | 400 | "Bad Request" (detail = field errors) |
| `Conflict` | 409 | "Conflict" |
| `Unauthorized` | 401 | "Unauthorized" |
| `Forbidden` | 403 | "Forbidden" |
| `Upstream` | 502 | "Bad Gateway" |
| `Timeout` | 504 | "Gateway Timeout" (inbound deadline, ADR-0025) |
| `Internal` / panic | 500 | "Internal Server Error" (sanitized) |

```rust
// ErrorMappingLayer: converts Service::Error (AppError) → IntoResponse, and
// wraps inner with catch_unwind (UnwindSafe) → 500 ProblemDetail as safety net.
pub struct ErrorMappingLayer;   // tower::Layer impl
```

### 5.5 `ProblemLayer` — the invariant made structural (increment 13)

§5's table covers what *our* code returns. It never covered what **axum** returns
on our behalf: `Path`/`Query`/`Json` rejections and the method-not-allowed response
are synthesized inside the routing machinery, so they reached clients as
`400 text/plain` / a bare `405` — two error shapes from one router, exactly the
thing `ErrorMappingLayer` was sketched above to prevent (the sketch assumed the
failures would arrive as `Service::Error`; in axum 0.8 they arrive as *responses*).

Shipped instead (`rust-boot-web/src/problem.rs`), applied **inside** `ContextLayer`
so the correlation echo still lands on rewritten responses:

```rust
pub struct ProblemLayer;                      // tower::Layer
pub struct ProblemService<S> { inner: S }     // Service<Request, Response = Response<Body>, Error = Infallible>

// in build_root_router_selecting:
router
    .fallback(not_found_fallback)
    .layer(ProblemLayer::new())   // inside
    .layer(ContextLayer::new(..)) // outside
```

The rules, all covered by `src/problem.rs` unit tests + `tests/rejections.rs`:

| Situation | Behavior |
|---|---|
| `status < 400` | passed through untouched, body never read |
| already `application/problem+json` | untouched (**idempotent**, and this check is the documented opt-out for a bespoke error body) |
| declared `content-length > 8 KiB` | untouched and **not consumed** (a deliberately streamed error keeps its bytes) |
| 4xx in another shape | rewritten: `type = …/errors/request-rejected`, `title` = canonical reason, `detail` = original text (marked `…[truncated]` if the cap was hit mid-stream) |
| 5xx in another shape | rewritten **without** `detail` — same non-leak rule as `AppError::Internal` (a raw 500 body can carry driver/SQL text) |
| any other header | preserved (`allow` on 405, `retry-after` on 429, correlation echo); `content-type`/`content-length`/`transfer-encoding` are replaced to describe the new body |

Consequences worth stating:

- **The panic safety net is *not* here.** `catch_unwind` remains unbuilt (§7's
  "Panic safety net" is still open): a panicking handler aborts the task in
  tokio's current setup rather than producing a 500. `ProblemLayer` only rewrites
  responses that actually come back.
- **Nested routers are covered** because the layer sits on the assembled root: an
  app's `nest("/actuator", …)` responses are normalized too (actuator's
  "no recorder installed" 503 becomes a problem document; its 200 Prometheus text
  is untouched, since `< 400` short-circuits).
- **Cost is bounded and error-only**: buffering happens exclusively for non-problem
  4xx/5xx bodies, so streaming success responses and normal payloads are unaffected.

---

## 6. Validation glue (`validator` crate)

Validation runs at the extractor boundary, turning `#[validate]` failures into a typed 400 `ProblemDetail` before the body reaches the service (HLD-03 §1.3).

```rust
// rust-boot-web/src/extract.rs

pub struct Validated<T>(pub T);                  // T: validator::Validate

impl<T, S> axum::extract::FromRequest<S> for Validated<axum::Json<T>>
where
    T: serde::de::DeserializeOwned + validator::Validate,
    S: Send + Sync,
{
    type Rejection = AppError;
    async fn from_request(req: axum::http::Request<axum::body::Body>, state: &S) -> Result<Self, Self::Rejection> {
        let axum::Json(body) = axum::Json::<T>::from_request(req, state).await
            .map_err(|_| AppError::Validation { errors: vec![] })?;
        body.validate()
            .map_err(|e| AppError::Validation { errors: map_errors(e) })?;
        Ok(Validated(axum::Json(body)))
    }
}
```

---

## 7. Proposed / open decisions

- **`AppError` shape** — **decided (Increment 5, 2026-11-23):** one framework-wide enum with `#[from] anyhow::Error` for the opaque internal arm (HLD-03 open Q1). `anyhow = "1"` was added to `[workspace.dependencies]`. Rationale: a single typed `IntoResponse` mapping is the `@ControllerAdvice` analogue; per-crate error types are converted at the layer boundary via `#[from]`.
- **`Validated<Json<T>>` vs. auto-check inside generated handlers** — **proposed** explicit `Validated<T>` extractor. Rationale: keeps the controller macro simple (passes standard extractors through untouched, ADR-0011) and makes validation opt-in per parameter.
- **`ContextLayer` vs `TraceLayer` ordering** — **proposed** `ContextLayer` outermost so the trace layer can read the already-scoped context to attach correlation fields. Rationale: trace fields depend on the resolved correlation id, which `ContextLayer` produces.
- **Panic safety net** — **proposed** `catch_unwind`-based layer requiring `UnwindSafe` bounds on the inner service. Rationale: tokio/axum futures are `UnwindSafe` in practice, but the exact `catch_unwind` crate path (`tower::catch_unwind` vs. hand-rolled) is an impl detail to pin.
- **CORS default** — **open**: `CorsLayer::permissive()` vs. config-driven `CorsLayer`. Not yet an ADR; spring `@CrossOrigin` is config-driven but permissive-by-default is friendlier for v1 examples.

## 8. Increment-5 scope decisions (decided 2026-11-23)

Recorded here so §1–§6 match what ships now; see also `docs/decisions/0011`
addendum and the plan `rust-boot-web-increment-5.md`.

- **Minimal substrate.** Ship `#[controller]`→`Router`, `Inject<T>`, a
  correlation-only `ContextLayer`, `AppError`/`ProblemDetail` (per-handler
  `IntoResponse`), `validate_controllers` + `build_root_router`, `oneshot` tests,
  `examples/web-demo`. **Deferred** `AuthLayer` (increment 9) and OTel
  `.instrument()`/`TraceLayer` correlation — the latter shipped in
  Increment 8 as `ContextLayer`'s `otel` feature (`rust-boot-web` now
  optionally depends on `rust-boot-observability`). `AuthLayer` was planned
  for increment 9 but **shipped instead as the extractor model**
  (`RequireAuth`/`CurrentUser`, no tower middleware) once HLD-01 N5 was
  read strictly — extractors cover the need, a middleware would reopen
  method-security scope; `rust-boot-web` still does not depend on
  `rust-boot-security` (the dependency runs the other way: security→web).
- **`Inject<dyn Trait + Send + Sync>` included now** (not deferred): one
  `FromRequestParts` impl over `T: ?Sized` (§2), hydration via
  `ctx.get_dyn` (ADR-0019), validated by the trait-object presence probe (§1.1).
- **API corrections applied to §1–§4:** `AppContext::get::<T>()` takes no name
  arg (TypeId-only); `injected` is `&[Injection]` (TypeId presence fns), not
  `&[&str]`; `with_context` is an `async fn` taking a `Future` (not a closure)
  — `context/task_local.rs:33`.
- **New example crate** `examples/web-demo` (workspace member) rather than
  extending `hello-world`, to keep the console sample stable.

---

## 9. Increment-12 reconciliation (2026-11-28)

Two additions, both driven by `rust-boot-test` needing the web layer to be
*sliceable*, and one gap the harness exposed.

- **`Injection` carries a `TypeId`** — the struct is now
  `{ display, type_id, present }`, with the macro emitting
  `type_id: || TypeId::of::<#ty>()` (valid for both concrete paths and
  `dyn Trait + Send + Sync`, mirroring `display`). Without it a slice cannot name
  its seeds: `display` is diagnostics and `present` is a closure over the
  context, so neither yields the identity the pruning walk needs. This is the
  last place where the TypeId-only revision (ADR-0008 amendment) had not reached.
- **Subset mounting** — `build_root_router_selecting(ctx, Some(&["OrderController"]))`,
  plus `selected_controllers(include)` and `assemble_router_selecting`. A
  per-controller test slice has to prune *and* decline to mount the controllers
  it removed collaborators from: `validate_controllers` walks the whole
  `CONTROLLERS` slice, so mounting a pruned controller would be a startup failure
  that the test never asked for. Selection is by `ControllerDescriptor::name`
  (the descriptor's diagnostics identity, not a resolution key) — no string-based
  DI is reintroduced: names decide *which controllers serve*, TypeIds still decide
  *what the graph can build*.
- **KNOWN GAP → resolved in increment 13** by `ProblemLayer` (new §5.5): an
  extractor rejection raised *before* a handler body runs (e.g. `Path<u64>` on
  `/orders/nope`) used to answer
  `400 text/plain — "Invalid URL: Cannot parse \`nope\` to a \`u64\`"`, bypassing
  the `AppError` → `ProblemDetail` mapping, so one router produced two error
  shapes. Spring's `@ControllerAdvice` maps `MethodArgumentTypeMismatchException`
  into the problem body; rust-boot now normalizes the same way, stack-wide.

---

## 10. Incoming request deadline (ADR-0025, implemented 2026-12-23)

> Status: implemented in `rust-boot-web` (`timeout.rs`, the
> `AppError::Timeout` variant, router wiring). This section records the design
> the code and tests were built against.

### 10.1 Config

```yaml
server:
  request-timeout-ms: 50000   # absent or 0 = no deadline
```

```rust
// rust-boot-web/src/timeout.rs
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    #[serde(alias = "request-timeout-ms")]
    pub request_timeout_ms: Option<u64>,
}
```

- Read from the merged `Config` in `build_root_router_selecting`
  (`ctx.config()`), not from a `#[config]` component — same link-independence
  rationale as `harden_router` (ADR-0023).
- Absent section ⇒ no deadline. Unparseable value ⇒ `WebError::InvalidConfig
  { section: "server", .. }` at startup.
- Not `deny_unknown_fields`: `server.*` is a shared namespace.

### 10.2 Layer

```rust
// rust-boot-web/src/timeout.rs
pub struct RequestTimeoutLayer { timeout: Duration }
pub struct RequestTimeoutService<S> { inner: S, timeout: Duration }
// Service<Request<Body>>: tokio::time::timeout(self.timeout, inner.call(req))
//   Ok(resp) => resp
//   Err(_)   => { tracing::warn!(timeout_ms, "incoming request timed out");
//                 AppError::Timeout.into_response() }
```

Requires tokio's `time` feature in `rust-boot-web`.

### 10.3 Wiring / order

```
ContextLayer (outermost)
  → RequestTimeoutLayer        // only when configured
    → ProblemLayer
      → Router
```

```rust
let router = assemble_router_selecting(..).fallback(..).layer(ProblemLayer::new());
let router = match request_timeout {
    Some(t) => router.layer(RequestTimeoutLayer::new(t)),
    None => router,
};
Ok(router.layer(context_layer).with_state(state))
```

- Inside `ContextLayer`: the timeout response keeps the correlation echo.
- Outside the router: extraction, extractors and handler are covered.
- `harden_router` stays last/outermost (headers/CORS decorate the 504 too).
- Opt-in: no config ⇒ no layer ⇒ zero behavior change.

### 10.4 Error contract

`AppError::Timeout` → 504, kind `https://rust-boot.dev/errors/timeout`,
title `Gateway Timeout`, fixed detail. No internal state.

### 10.5 Tests

- Slow handler + `server.request-timeout-ms = 20` ⇒ 504,
  `application/problem+json`, kind `.../timeout`, and the response arrives
  before the 200 ms handler could finish (the future was dropped).
- Fast handler passes under a generous deadline.
- No config ⇒ no layer installed (opt-out is the default; the config binding test covers absent/`0`).
- Timeout response carries the correlation echo (layer order).
- `AppError::Timeout` status/problem mapping unit test.
- Router build rejects a malformed `server.request-timeout-ms`.
