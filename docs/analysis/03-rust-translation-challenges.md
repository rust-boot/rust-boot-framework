# Spring → Rust Translation Challenges

**Purpose:** Catalog the *hard* problems a Spring Boot-like framework faces in Rust, each
with: the problem, the naive approach and why it fails, and 2–3 candidate Rust solutions
(with real crates where relevant). This doc is where the feasibility verdicts from
`02-spring-runtime-mechanisms.md` get turned into concrete design options. It contains
**no implementation code** and **no final decisions** — options only, ranked by opinion.

**Feeds into:** `docs/hld/01-architecture-overview.md` (chooses among these options) and
the ADRs in `docs/decisions/`.

---

## 1. No runtime reflection / dynamic proxies → DI container design

**Problem:** Spring's entire container assumes it can (a) discover classes on a classpath,
(b) inspect constructor signatures at runtime, and (c) instantiate and inject by
reflection. Rust has none of these.

**Naive approach & why it fails:** A runtime "registry" where beans are registered by
string/type name into a `HashMap<TypeId, Box<dyn Any>>`, with dependencies resolved by
trying `TypeId` lookups at startup. It *fails* because (a) `Box<dyn Any>` erases the type
so you must downcast everywhere, (b) type parameters and lifetimes are lost, (c) there is
no reflection to enumerate constructor parameters — you'd hand-write every factory, and
(d) the whole thing is dynamically typed, discarding Rust's safety.

**Candidate solutions:**

- **A — Proc-macro attribute registration + compile-time graph.** A `#[component]`
  attribute macro generates a static `ComponentDef` describing the type's constructor
  parameter types *as types* (via a generated `fn build(...) -> Self`), and registers it
  into a linker-collected table via **`inventory`** or **`linkme`**. Wiring becomes a
  type-level computation: the framework knows, at compile time, that `Foo` needs `Db`,
  `Pool`, etc. Strengths: fully type-safe, zero unsafe, cycle detection at compile time.
  Weaknesses: needs a macro per component; conditional/plugin composition across crates is
  bounded by what `linkme` can merge.
- **B — Manual registration (builder/context struct).** Users write
  `ctx.register(Foo::new).register(Db::new)` in an explicit `Application` builder.
  Strengths: dead simple, no magic, fully explicit, trivial to reason about. Weaknesses:
  verbosity kills the "convention-over-configuration" feel; no automatic discovery.
- **C — Runtime registry with trait objects (`Box<dyn Service>`).** A hybrid where a
  *small* set of well-known traits (e.g. `Repository`, `Controller`) are stored as trait
  objects, with typed access via `Arc<dyn Trait>`. Strengths: supports plugin/extension
  registration at runtime. Weaknesses: only works for object-safe traits; per-trait
  boilerplate; loses constructor-injection for arbitrary types.

**Opinion:** A for the core graph + C for extensibility seams, with B as a fallback/escape
hatch. The exact mix is an HLD decision.

## 2. Circular dependencies

**Problem:** Spring tolerates setter/field cycles via its three-level cache; many real
Spring apps (often accidentally) rely on it. Rust's ownership/borrow model makes a
half-initialized shared object essentially impossible to express safely.

**Naive approach & why it fails:** Mirror Spring — create `Arc<Foo>` early, register it,
then populate it later. *Fails* because you can't hold `Arc<Foo>` and simultaneously get
`&mut Foo` to finish initialization under the borrow checker without interior mutability,
and even with `Mutex` you now have a partially-initialized bean visible to the rest of the
graph (a correctness hazard, not just an ergonomic one).

**Candidate solutions:**

- **A — Compile-time cycle detection.** Because the wiring graph is known to the macro at
  compile time (solution 1A), cycles can be *rejected at compile time* with a clear
  "dependency cycle: A → B → A" error. Strictly better than Spring's silent runtime
  tolerance, at the cost of rejecting some designs Spring would accept.
- **B — `Arc` late binding / `OnceCell`.** For genuinely-needed runtime cycles (rare),
  depend on `Arc<OnceLock<T>>` or an explicit `late_bind()` step. Works, but leaks
  complexity and defeats the "everything wired up front" guarantee.
- **C — Restructure the graph.** Move the shared logic to a third service (`A → C`, `B →
  C`), which is the idiomatic answer in ~all cases. Framework can *suggest* this in the
  error message.

**Opinion:** A is the headline feature; B as an explicit opt-in; C as the guidance.

## 3. Shared mutable state / singleton beans

**Problem:** Spring singletons are freely mutable and shared across threads; Rust forbids
shared mutation by default. A naive port (make every singleton `static mut` or `&mut`)
doesn't compile; the common "just wrap it in `Arc<Mutex<_>>`" reflex brings its own
problems (lock contention, deadlock risk, coarse-grained locking).

**Naive approach & why it fails:** `Arc<Mutex<T>>` for every bean. *Fails* for throughput
(repeated short-lock contention), for composition (holding a lock across `.await` is a
classic async deadlock/cancellation bug), and for ergonomics (`.lock().unwrap()` noise
everywhere).

**Candidate solutions:**

- **A — Stateless / `&self` services by default.** Design services to take their
  dependencies by `Arc` and be otherwise immutable; mutable state is pushed into dedicated
  stores (a DB, a cache, a channel). Closest to Spring's own *guidance* that singletons be
  stateless. Zero contention, borrow-checker friendly.
- **B — `Arc<RwLock<T>>` / `Arc<Mutex<T>>` where genuinely needed.** For config caches,
  counters, or hot-reloaded state. Fine at small scale; avoid holding across `.await`.
- **C — Actor model.** Wrap stateful singletons as actors (`tokio::spawn` + mpsc) so all
  mutation is serialized by the actor. Strong isolation, but heavier and async-only.

**Opinion:** A as the default convention the framework *encourages*, B as the provided
building block, C documented as an escape hatch. The framework should *not* try to make
every bean stateful the way Spring permits.

## 4. `@Transactional` without proxies

**Problem:** `@Transactional` relies on the proxy intercepting a method call, opening a
transaction, committing/rolling back on return/throw. Rust has no proxies, and async +
SQL transactions have a specific extra problem: **a transaction (and its DB connection)
cannot be held across `.await` points** in the same way — with `sqlx`, the `Transaction`
owns a mutable reference to the pool/connection, so it is `!Send`/borrowed and cannot
simply live in a task-local that suspends arbitrarily; with connection-per-task pools you
must keep the transaction bound to a single logical unit of work.

**Naive approach & why it fails:** A `#[transactional]` macro that opens a transaction at
the top of the function and commits at the end. *Fails* for async functions because the
`Transaction` type borrows from the pool/connection in a way that conflicts with holding
it across `.await`, and because "commit on the happy path / rollback on error" is easy to
get subtly wrong with early returns and `?`.

**Candidate solutions:**

- **A — Explicit guard type.** Provide `Transaction<'a, DB>` as a value you obtain and use
  in a closure: `tx.run(|tx| async { ... }).await` (or `pool.begin()` and commit
  explicitly). The borrow checker enforces that the transaction can't outlive its scope;
  commit/rollback is explicit and auditable. This is the *idiomatic* Rust answer and maps
  to `sqlx`/`SeaORM` naturally.
- **B — Body-rewriting proc macro.** A `#[transactional]` attribute on an `async fn` that
  rewrites the body into `let mut tx = pool.begin().await?; ...; tx.commit().await?` with
  `Drop`-based rollback on error. Achievable, but fragile: the macro must handle `.await`,
  `?`, early `return`, and nested async blocks correctly, and it fights the borrow checker
  exactly where (A) doesn't.
- **C — Task-local transaction context + middleware.** Store the active transaction in a
  `tokio::task::TaskLocal`, and have repositories join it implicitly. Closest to Spring's
  "invisible transaction," but requires `!Send`-friendly task locals, careful scoping, and
  works against `sqlx`'s borrowing model; the `async` + connection lifetime issue makes
  this the hardest option to get sound.

**Opinion:** A as the shipped primitive; B as a thin ergonomic sugar *on top of* A, only
if the borrow-checker fights can be resolved; C is likely out of scope for v1. This is one
of the top open questions.

## 5. Async runtime coupling & handler ergonomics

**Problem:** Spring WebMVC is blocking (thread-per-request) and WebFlux is reactive; Rust
web frameworks are overwhelmingly `tokio`-async. The framework must pick a runtime and a
handler signature, and live with the ergonomic consequences (`Send` bounds, `.await`
noise, lifetimes in extractors).

**Naive approach & why it fails:** A single `async fn(handler)` with a generic signature
`async fn(Request) -> Response` and everything behind trait objects. *Fails* because
generic extractors and borrowed request parts don't erase well into `Box<dyn Future>`
without `#[async_trait]` (allocation + `Send` bounds), and because you lose compile-time
checking of what each handler needs.

**Candidate solutions:**

- **A — axum-style typed extractors.** Handlers are generic functions whose parameters
  implement `FromRequestParts`/`FromRequest`; the router macro checks them at compile
  time. This is the ergonomic ceiling of the current ecosystem and doubles as a DI-ish
  pattern (extractors inject state, headers, path, body). **Build on axum.**
- **B — actix-web extractors.** Similar idea, different runtime and middleware model
  (own service abstraction vs. tower). Slightly heavier, historically fast, but the tower
  ecosystem is broader.
- **C — Abstract over the runtime.** Define handler/context traits independent of
  tokio, letting the app choose. Ambitious; most users just want tokio, and abstracting
  adds `async`-trait and generic lifetime pain for little payoff.

**Opinion:** A — adopt axum + tower as the HTTP substrate and make *it* the web layer,
adding Spring-flavored conventions on top, rather than re-implementing an HTTP server.
Resolved in HLD but flagged here as the highest-leverage reuse decision.

## 6. Lazy loading & ORMs — no Hibernate equivalent

**Problem:** `spring-data-jpa` gives repository interfaces, query derivation, lazy
associations, and dirty checking — none of which exist in Rust. Rust's ORMs are explicit
and compile-time-ish; there is no runtime proxy to make lazy loading transparent.

**Naive approach & why it fails:** Ship a `Repository` trait over an ORM and a
`#[derive(Entity)]` hoping to emulate JPA. *Fails* because (a) lazy loading requires
generated proxies or field-access instrumentation Rust doesn't do, and (b) dirty checking
needs an identity map + snapshot diffing that no Rust ORM maintains; naive eager loading
then explodes into N+1 queries, which JPA *hides* (and Rust exposes).

**Candidate solutions:**

- **A — `SeaORM`.** Entity-centric, async, has a repository-ish `EntityTrait` with
  `find_by_*` helpers and relationships (eager/`.find_with_related`). Closest in *shape*
  to JPA entities; no lazy loading (explicit `.find_related`), no dirty checking.
- **B — `sqlx`.** Compile-time-checked raw SQL (macros validate against a real DB schema).
  Most control, zero magic, but the least "repository"-like; query derivation must be
  built on top or omitted.
- **C — `Diesel`.** Compile-time typed query DSL, synchronous by default (async via
  `diesel-async`), strongest type-safety for queries. Less "entity" shaped, more
  query-builder shaped; steep learning curve.

**Opinion:** A as the default "entity/repository" story for parity feel; B as the
power-user/control path; a thin `rust-boot` repository layer (macro-generated CRUD +
derived finders) on top of SeaORM to approximate Spring Data JPA. Lazy loading is
**explicitly out of scope** — document N+1 guidance instead of hiding it.

## 7. Configuration binding — no relaxed binding

**Problem:** Spring's relaxed binding (`myServiceUrl` ≡ `my_service_url` ≡ `MYSERVICEURL`
≡ `my.service.url`) and 17-layer precedence merge must be reproduced or consciously
constrained.

**Naive approach & why it fails:** `env!("VAR")` and a hand-rolled `HashMap<String,
String>`. *Fails* on layering (env vs. file vs. default vs. profile), on typed coercion
(durations, sizes, enums, nested structs), and on the kebab/camel/env aliasing users
expect.

**Candidate solutions:**

- **A — `figment`.** Layered `Provider`s (defaults, file, env, profile files) merged in
  order, with `serde` deserialization to typed structs. Directly maps to Spring's
  "defaults < application.yml < profile < env < args" precedence; the closest crate to the
  whole story. Extend with a custom `Provider`/`Serializer` for relaxed aliasing if
  needed.
- **B — `config-rs` + `envy`.** `config` for layered file/env merge (HOCON/TOML/YAML),
  `envy` for direct env-var → struct binding with serde renames. Mature, but its merging
  model is a bit less elegant than `figment` for profile-specific overlays.
- **C — `serde` alone + a small canonicalization layer.** Hand-roll: deserialize YAML,
  then apply env overrides via a canonicalizer that maps `MY_SERVICE_URL` → `myServiceUrl`
  → field `url` under `service`. Maximum control; most work; risk of reinventing
  `figment`.

**Opinion:** A (`figment`) as the base; build a thin relaxed-binding canonicalizer (kebab
↔ snake ↔ camel, upper-case env) as a first-class rust-boot feature, since it's a
signature Spring DX that no crate fully provides.

## 8. Auto-configuration without a classpath

**Problem:** Spring's `@ConditionalOnClass`/`@ConditionalOnMissingBean` answer "is library
X on the classpath" and "has the user already defined a bean" at *runtime*. Rust has no
classpath; dependency presence is a *compile-time* Cargo concern.

**Naive approach & why it fails:** A runtime plugin registry of `Box<dyn Autoconfigure>`
that inspects some global state. *Fails* to answer the "is the dependency even compiled
in" question at all, and can't express type-level "missing bean" without dynamic typing.

**Candidate solutions:**

- **A — Cargo features + `#[cfg]`.** "Starter" = a feature flag enabling optional deps
  and cfg-gated config modules. `@ConditionalOnClass` → `#[cfg(feature = "postgres")]`;
  profiles → feature-ish cfg or runtime profile. Compile-time, zero overhead, fully typed.
  Weakness: "missing bean" (user overrode) is harder — needs a compile-time type check.
- **B — Runtime capability detection.** A registry of contributed capability objects
  (`inventory`-registered) that the container merges at startup; the app can query "is a
  `Postgres` capability present." Flexible for plugin ecosystems; weaker compile-time
  guarantees; more machinery.
- **C — Hybrid (compile-time type-level "missing bean" + features).** Use the
  component-registry (doc 02 §1) to answer `@ConditionalOnMissingBean` at compile time —
  a macro can check whether a bean of type `T` is already registered in the current graph
  and skip generating its own. This is the closest analogue and likely the differentiator.

**Opinion:** A for the base, C for `OnMissingBean` semantics, B only if a runtime plugin
story is a requirement. Whether "auto-configuration" is primarily A or C is the central
HLD question.

## 9. Error handling — exceptions vs. `Result`

**Problem:** Spring uses exceptions thrown anywhere in the call stack, caught centrally by
`@ControllerAdvice`/`@ExceptionHandler` and mapped to HTTP responses (`ProblemDetail`).
Rust propagates `Result` explicitly; there is no stack unwinding to intercept (panics are
not a control-flow mechanism and must not be used as such).

**Naive approach & why it fails:** A catch-all `Box<dyn Error>` with a single error type
and a giant `match`. *Fails* on ergonomics (loses typed context), on HTTP mapping (which
status for which error), and on the loss of structured problem details.

**Candidate solutions:**

- **A — `thiserror` for typed app errors + a framework `Error` enum.** Handlers return
  `Result<T, AppError>`; a central mapping layer (`IntoResponse` for `AppError`, or a
  tower layer) converts variants to status + `ProblemDetail`. `thiserror` derives
  `Display`/`source`; the framework defines the HTTP contract. This is the direct analogue
  of `@ControllerAdvice`.
- **B — `anyhow` for infallible-style internal errors + typed boundary errors.** Use
  `anyhow`/`Box<dyn Error>` internally (opaque, convenient), convert to a typed error at
  the handler boundary. Fast to write; loses per-variant control.
- **C — Middleware-level error mapping (tower layer).** A `HandleErrorLayer`-style layer
  that catches a single error type and maps it. Works but is less ergonomic than
  `IntoResponse`-based mapping for per-variant logic.

**Opinion:** A for the framework's public contract (typed, `ProblemDetail`-friendly); B
for internal code; C as an escape hatch. Panics should map to 500 via a catch-unwind layer
*only* as a safety net, never as a control-flow feature.

## 10. Bean lifecycle & ordering — `Drop` vs. explicit hooks

**Problem:** Spring has rich lifecycle callbacks (`@PostConstruct`, `@PreDestroy`,
`InitializingBean`, `DisposableBean`, `SmartLifecycle`, `@Order`, `@DependsOn`) with
deterministic startup/shutdown ordering. Rust has `Drop` (reverse construction order,
synchronous, no errors) and `async` cleanup (no async `Drop`).

**Naive approach & why it fails:** Rely on `Drop` for cleanup. *Fails* because `Drop` is
infallible and synchronous — you cannot `await` a graceful shutdown (flush DB, drain
connections), cannot report errors, and ordering is only *reverse-construction*, which
doesn't express Spring's explicit `@DependsOn`/phase ordering.

**Candidate solutions:**

- **A — Explicit `Lifecycle` trait + `start()`/`stop()` async methods** invoked by the
  container in dependency order at startup and reverse order at shutdown. Mirrors
  `SmartLifecycle`. The container owns beans and drives the hooks; `Drop` remains the
  last-resort sync cleanup.
- **B — `Drop`-only, synchronous.** Simplest; document that async shutdown must be done
  manually. Insufficient for DB pools / background tasks.
- **C — `#[post_construct]`/`#[pre_destroy]` proc macros** that inject calls into a
  generated lifecycle wrapper. Nice ergonomics but must still sit on top of (A)'s
  explicit trait; macros can't make `Drop` async.

**Opinion:** A (explicit `Lifecycle` with async `start`/`stop`) as the shipped mechanism;
C as ergonomic sugar; document `Drop`'s limits clearly. Startup ordering = construction
order, shutdown = reverse, plus explicit `DependsOn` metadata from the registry.

## 11. Test slices — partial-context testing

**Problem:** Spring's `@WebMvcTest` boots *only* the web layer (mocked services);
`@DataJpaTest` boots only persistence; this makes tests fast and focused. Reproducing
"boot a partial context with real web stack but mocked collaborators" requires the
framework to be *composable* at the unit level.

**Naive approach & why it fails:** A single `build_context()` that wires *everything*;
tests just use it. *Fails* because you can't isolate the web layer without mock services,
and full-context tests are slow and force you to stand up real DBs.

**Candidate solutions:**

- **A — Compose the context from the component graph.** Because the DI graph is known at
  compile time (doc 02 §1), a test can *select a subgraph* (e.g., "only controllers +
  their direct deps, with deps stubbed") and build a partial router. A macro like
  `#[web_slice]` could generate a test harness that injects `Mock`/`Stub` impls for the
  boundary. This is the structural payoff of compile-time DI.
- **B — Trait-object seams for mocking.** Define service traits (`trait UserRepo`) and use
  `mockall` to generate mocks; a slice test wires real controllers to mock repos through
  the same registry. Works today, more manual.
- **C — `testcontainers` for full-stack tests.** Skip slicing; run real deps in Docker
  (`testcontainers` crate) and boot a full context. Realistic but slow; complements rather
  than replaces slices.

**Opinion:** B as the immediate, zero-magic path (`mockall` + traits); A as the
differentiator to build (compile-time subgraph selection); C for the integration tier.

## 12. Method security / AOP pointcuts — what is honestly out of scope

> **Status (2026-12-13, ADR-0020):** the *authentication* half now ships —
> `Principal`, `Authenticator`, `JwtAuthenticator` (JWT/JWKS), the
> `require_authenticated` middleware, and the `RequireAnyRole<R>` extractor
> (401 vs 403). Per-handler role checks are therefore first-class; only the
> *pointcut* half of this section remains out of scope.

**Problem:** Spring Security's method security (`@PreAuthorize`, `@Secured`) and general
AOP pointcuts (`execution(* com.foo..*.*(..))`) require intercepting arbitrary method
calls via proxies — the one mechanism Rust categorically cannot reproduce (no dynamic
proxies, no runtime codegen, no general pointcut matching).

**Naive approach & why it fails:** A `#[pre_authorize]` macro that wraps the function
body. *Partially works* for the specific case, but it is *not* general AOP: there is no
way to express a pointcut like "every method in this package starting with `find`," no
way to advise third-party or already-compiled code, and every concern needs its own
macro. Chasing general AOP in Rust is a losing battle.

**Honest scope statement:**

- **In scope:** request-scoped authorization as middleware/extractors (the axum/tower
  pattern); a `#[pre_authorize("role")]` *function-body* macro as syntactic sugar over an
  explicit check; row/entity-level guards as types.
- **Out of scope:** general pointcut expressions, runtime proxy interception, advising
  third-party code, "security by annotation on any arbitrary method."

**Candidate solutions:**

- **A — Middleware + extractors for authorization.** A `RequireAuth`/`CurrentUser`
  extractor and an authorization `tower::Layer` cover the vast majority of real needs and
  are fully typed.
- **B — Function-body macro `#[require_role("admin")]`.** Pure syntax sugar over an
  explicit `ensure!(user.is_admin(), ...)`; no interception, so no proxy pitfall, but
  limited to code you own and annotate.
- **C — Declare general AOP out of scope.** The honest answer: Spring-style pointcuts have
  no Rust equivalent and should be replaced by the layers/middleware model, not emulated.

**Opinion:** A is the shipped mechanism; B optional; C is the documented position — this
is a deliberate non-goal, not a gap to be "solved."

---

## Summary: Spring capability → Rust feasibility → recommended approach

| Spring capability | Feasibility | Recommended approach |
|---|---|---|
| Constructor DI + component registry | **Full** | Proc-macro registration + compile-time graph (`inventory`/`linkme`) |
| Classpath scanning | **Full (different paradigm)** | Linker-collected static registration table |
| Circular dependency tolerance | **Partial** | Compile-time rejection + `Arc` late-binding opt-in |
| Bean scopes (singleton/prototype/request) | **Partial** | Singleton default; per-request data via extractors |
| Auto-configuration / starters | **Partial (re-imagined)** | Cargo features + `cfg` + type-level `OnMissingBean` |
| Config binding + precedence + profiles | **Full** | `figment` + relaxed-binding canonicalizer |
| Relaxed binding (full) | **Partial** | Subset: kebab/snake/camel/env unification |
| Web routing / extractors / middleware | **Full** | axum + tower, Spring conventions on top |
| Validation | **Full** | `validator` derive |
| Error handling / `@ControllerAdvice` | **Full (different paradigm)** | `thiserror` + typed `IntoResponse` mapping layer |
| Transactions (declarative) | **Partial** | Explicit guard type; optional body-rewrite macro |
| JPA/Hibernate (lazy, dirty-check) | **Partial / Different paradigm** | SeaORM entities + explicit loading; lazy-loading out of scope |
| Repository query derivation | **Partial** | Macro-generated CRUD + finders over SeaORM/sqlx |
| Connection pooling | **Full** | `deadpool`/`bb8`/`sqlx` pools |
| Migrations (Flyway/Liquibase) | **Full** | `refinery` / `sqlx migrate` |
| Events (sync) | **Full** | `tokio::sync::broadcast` |
| Transactional events | **Partial** | Explicit transaction-guard commit/rollback hook |
| Scheduling / async | **Full** | `tokio-cron-scheduler` + `tokio::spawn` |
| Caching abstraction | **Partial** | `moka` + thin guard wrapper |
| Observability (tracing/metrics/health) | **Full** | `tracing` + `opentelemetry` + `metrics` + health endpoint |
| Test slices | **Partial** | `mockall` traits now; compile-time subgraph later |
| Testcontainers | **Full** | `testcontainers` crate |
| Authentication (JWT/JWKS) | **Full** | `Principal` + `Authenticator` + `JwtAuthenticator` (ADR-0020) |
| AOP pointcuts / pointcut-style method security | **Out of scope** | Middleware + typed role guards (`RequireAnyRole`); document as non-goal |
| Dynamic proxies (general) | **Out of scope** | Replace with layers/guards/macros |
| Hot reload (devtools) | **Out of scope** | `cargo watch` + livereload |
| SpEL | **Out of scope** | Typed config; security predicates are Rust (ADR-0020) |

---

## Open Questions

1. **Auto-configuration model** — features-only (`cfg`) vs. a runtime capability registry
   vs. compile-time `OnMissingBean`. This determines the whole starter architecture.
2. **Transaction ergonomics** — can a `#[transactional]` body-rewrite macro be made sound
   and ergonomic over async, or do we ship only the explicit guard? (Highest-risk design
   item; see §4.)
3. **OR M default** — commit to SeaORM-as-default (entity parity) vs. sqlx-as-default
   (control + compile-time SQL), and how much "Spring Data JPA"-style derivation to build.
4. **HTTP substrate** — is rust-boot a *layer over axum* (recommended) or its own router,
   and do we depend on tower or abstract it?
5. **Relaxed binding scope** — how far to push name canonicalization and whether to fork
   or extend `figment`.
