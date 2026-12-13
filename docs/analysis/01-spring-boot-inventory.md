# Spring Boot Building Blocks — Inventory

**Purpose:** Enumerate, category by category, everything a Spring Boot application
gets "out of the box," with a note on *what problem each piece solves* and whether it is
**RUNTIME** (reflection / dynamic proxy / bytecode-generation based) or **COMPILE-TIME
friendly**. This inventory is the source of truth for what rust-boot must support — and
must consciously *not* support. It deliberately contains **no HLD/LLD decisions**; those
are derived later from this doc and from `03-rust-translation-challenges.md`.

**Feeds into:** `02-spring-runtime-mechanisms.md` (how these run under the hood),
`03-rust-translation-challenges.md` (what is hard to port), and eventually
`docs/hld/01-architecture-overview.md`.

Legend used throughout:

| Tag | Meaning |
|---|---|
| `RUNTIME` | Depends on reflection, dynamic proxies, bytecode generation, or classloader tricks. Hardest for Rust. |
| `COMPILE` | Resolvable at compile time (generics, macros, static metadata). Portable to Rust. |
| `MIXED` | Usable either way, or has both a runtime and a compile-time flavor. |

---

## 1. Core Container (IoC / DI)

| Building block | What it does | Problem it solves | Mode |
|---|---|---|---|
| **IoC container (BeanFactory / ApplicationContext)** | Owns bean definitions, instantiates objects, injects dependencies, manages lifecycle. `BeanFactory` is the lazy low-level interface; `ApplicationContext` adds eager singleton init, event publishing, i18n, resource loading. | Removes manual `new` and wiring; centralizes object construction, scope, and lifecycle. | `RUNTIME` (class-based registry) |
| **Constructor injection** | Dependencies declared as constructor parameters, resolved by type/name. | Immutability-friendly, testable, catches missing deps at startup. | `MIXED` (type resolution is static; name/qualifier is runtime) |
| **Setter injection** | Dependencies injected via setters after construction. | Optional/overridable dependencies; legacy. | `RUNTIME` |
| **Field injection** | `@Autowired` on private fields, set via reflection. | Less boilerplate. | `RUNTIME` (reflection into private fields) |
| **Bean scopes: singleton** | One instance per container. | Default; shared stateless services. | `COMPILE`-friendly (static singleton) |
| **Bean scopes: prototype** | New instance on each injection/request. | Stateful, per-use objects. | `MIXED` |
| **Bean scopes: request / session / application / websocket** | Instance bound to HTTP request/session/etc. | Per-request state without passing it around. | `RUNTIME` (needs web-context proxy) |
| **Stereotype scanning (`@Component`, `@Service`, `@Repository`, `@Controller`)** | Classpath scanning finds annotated classes and registers them as beans. | Zero-config registration; naming/role conventions. | `RUNTIME` (classpath scan) — *but* a compile-time analogue (macro/registry) exists |
| **`@Configuration` + `@Bean`** | A config class declares factory methods returning beans. | Programmatic, explicit bean definitions. | `RUNTIME` (method interception via `@Configuration` proxy) |
| **`@Conditional*` family** | `@ConditionalOnClass`, `@ConditionalOnMissingBean`, `@ConditionalOnProperty`, `@ConditionalOnExpression`, `@ConditionalOnBean`, `@ConditionalOnWebApplication`, custom `Condition`. | Register a bean only when preconditions hold; the backbone of auto-configuration. | `MIXED` (property/class presence is quasi-static) |
| **`@Profile`** | Activate a set of beans only for named profiles (dev/test/prod). | Environment-specific wiring. | `MIXED` |
| **`@Qualifier` / `@Primary`** | Disambiguate multiple beans of the same type. | Resolve ambiguity deterministically. | `MIXED` |
| **`@Lazy`** | Defer bean instantiation until first use. | Faster startup; break startup-order cycles. | `MIXED` |
| **`@Value`** | Inject a property or SpEL expression into a field. | Simple config injection. | `RUNTIME` (SpEL, reflection) |
| **`@ConfigurationProperties`** | Bind a whole prefix of properties onto a typed POJO. | Type-safe, structured config. | `MIXED` (binding can be generated) |
| **Spring EL (SpEL)** | Expression language evaluated at runtime (`#{...}`). | Dynamic expressions in annotations/config. | `RUNTIME` (interpreter) |

## 2. Auto-configuration & Externalized Configuration

| Building block | What it does | Problem it solves | Mode |
|---|---|---|---|
| **Starters** (`spring-boot-starter-web`, `-data-jpa`, …) | Maven/Gradle BOMs that aggregate transitive dependencies with coherent versions. | One dependency gives a coherent, version-tested stack. | `COMPILE` (dependency aggregation — pure build concern) |
| **`spring.factories` / `META-INF/spring/...AutoConfiguration.imports`** | Declares auto-configuration classes discovered at startup. | Plugin-style discovery without user code. | `RUNTIME` (classloader resource scan) |
| **Condition evaluation order** | `@AutoConfiguration` ordering + `@AutoConfigureBefore/After` + condition phases (class → bean → property). | Deterministic layering of autoconfig from many jars. | `RUNTIME` |
| **`@ConditionalOnClass` / `@ConditionalOnMissingBean` / `@ConditionalOnProperty`** | Fine-grained activation gates. | Back off when a library or user bean already exists. | `MIXED` |
| **Externalized configuration** (`application.yml`, `.properties`, env vars, args, profiles) | Configuration sourced from many locations merged in defined precedence. | 12-factor config, per-env overrides without rebuild. | `MIXED` (parsing static; precedence merge is runtime but data-driven) |
| **Property precedence order** | See full order in `02-spring-runtime-mechanisms.md` §5. | Deterministic override semantics. | `RUNTIME` (merge) |
| **Relaxed binding** | `my-service.url`, `myServiceUrl`, `MYSERVICE_URL`, `my_service_url` all bind to `myService.url`. | Tolerant property naming. | `RUNTIME` (name canonicalization) |
| **`spring-boot-devtools`** | Hot restart, live reload, debug flags. | Fast dev loop. | `RUNTIME` (classloader restart) |
| **Actuator** (`/actuator/health`, `metrics`, `env`, `beans`, `loggers`, …) | Operational endpoints for observability and management. | Production readiness. | `RUNTIME` |

## 3. Web (Servlet & Reactive)

| Building block | What it does | Problem it solves | Mode |
|---|---|---|---|
| **`spring-webmvc` (Servlet)** | Blocking, thread-per-request MVC stack on Servlet containers (Tomcat/Jetty). | Mature, universal HTTP. | `RUNTIME` |
| **`spring-webflux` (Reactive)** | Non-blocking, event-loop stack (Netty), `Mono`/`Flux`. | High concurrency, backpressure. | `RUNTIME` (reactive types are compile-time, but engine is runtime) |
| **`DispatcherServlet`** | Front controller: routes every request through handler mapping → handler → view/return handling. | Single entry point, uniform pipeline. | `RUNTIME` |
| **Controllers + `@RequestMapping` family** (`@GetMapping`, `@PostMapping`, path variables, params, headers, produces/consumes) | Map HTTP requests to handler methods. | Declarative routing. | `RUNTIME` (method scanning + annotation metadata) — *compile-time analogue: macro-generated routing tables* |
| **Argument resolvers** (`@RequestParam`, `@PathVariable`, `@RequestBody`, `@ModelAttribute`, `Principal`, …) | Convert request parts into typed method parameters. | Type-safe handler signatures. | `RUNTIME` (registry of resolvers) — *Rust analogue: axum extractors* |
| **Message converters (Jackson)** | Serialize/deserialize request/response bodies (JSON/XML). | Transparent body binding. | `MIXED` (serde is compile-time) |
| **Bean Validation (`jakarta.validation`, Hibernate Validator)** | `@Valid`, `@NotNull`, `@Size`, custom constraints. | Declarative input validation. | `RUNTIME` (reflection over annotations) — *Rust analogue: `validator` crate derive* |
| **Exception handling** (`@ControllerAdvice`, `@ExceptionHandler`, `ResponseEntityExceptionHandler`, RFC 7807 `ProblemDetail`) | Map exceptions to HTTP responses centrally. | Uniform error contracts. | `RUNTIME` — *Rust analogue: middleware/error layers* |
| **Filters** (`javax/servlet.Filter`, `OncePerRequestFilter`) | Pre/post processing around the whole chain. | Cross-cutting HTTP concerns. | `RUNTIME` — *Rust analogue: tower layers* |
| **Interceptors** (`HandlerInterceptor`) | Pre/post around handler invocation, after resolution. | Handler-level cross-cutting. | `RUNTIME` |
| **CORS** | `@CrossOrigin` / global config. | Browser security policy. | `RUNTIME` |
| **Multipart** | File upload handling. | Uploads. | `RUNTIME` |
| **Static content / resource handling** | Serve static assets, caching, `WebMvcConfigurer`. | Frontend assets. | `RUNTIME` |

## 4. Data

| Building block | What it does | Problem it solves | Mode |
|---|---|---|---|
| **`spring-data-jpa` repositories** | Interface with query methods (`findByLastNameAndAge`), CRUD, pagination, sorting. | Eliminate boilerplate persistence code. | `RUNTIME` (proxy implementing user interface, query derivation at startup) |
| **Query derivation** | Parse method name → JPQL/SQL. | Declarative queries by name convention. | `RUNTIME` (string parsing) — *Rust analogue: macro or explicit query* |
| **Specifications (Criteria API)** | Type-safe, composable query predicates. | Dynamic queries. | `RUNTIME` |
| **`@Transactional`** | Declarative transaction boundary; propagation (`REQUIRED`, `REQUIRES_NEW`, `NESTED`, …), isolation levels, rollback rules. | Correct multi-statement consistency. | `RUNTIME` (proxy) — *Rust analogue: explicit guard/context (see §4 of doc 03)* |
| **Connection pooling (HikariCP)** | High-performance pool. | Connection reuse, throughput. | `RUNTIME` (library; easy to port — `deadpool`, `bb8`, `r2d2`) |
| **Flyway / Liquibase** | Versioned schema migrations. | Reproducible DB schema. | `RUNTIME` (tool) — *Rust analogue: `refinery`, `sqlx migrate`* |
| **Caching abstraction** (`@Cacheable`, `@CacheEvict`, `@CachePut`, cache managers) | Declarative caching with pluggable backends (Caffeine, Redis). | Reduce load; consistent eviction. | `RUNTIME` (proxy) — *Rust analogue: `moka` + manual/trait guard* |

## 5. Cross-cutting

| Building block | What it does | Problem it solves | Mode |
|---|---|---|---|
| **AOP** (aspects, pointcuts, advice: before/around/after, JDK dynamic proxies + CGLIB) | Intercept method calls matching a pointcut. | Separate cross-cutting concerns. | `RUNTIME` (proxy/bytecode) |
| **Scheduling** (`@Scheduled`, `@EnableScheduling`) | Cron/fixed-rate task execution. | Background jobs. | `MIXED` — *Rust analogue: `tokio-cron-scheduler`, manual loops* |
| **Async** (`@Async`, `@EnableAsync`) | Run a method on a thread pool. | Offload blocking work. | `RUNTIME` (proxy) — *Rust analogue: `tokio::spawn`* |
| **Events** (`ApplicationEvent`, `@EventListener`, `ApplicationEventPublisher`, `@TransactionalEventListener` + phases) | Publish/subscribe within the app. | Decouple producers/consumers. | `MIXED` — *Rust analogue: `tokio::sync::broadcast`, `event-listener`* |
| **Retry** (Spring Retry, `@Retryable`) | Re-invoke failing operations with backoff. | Transient fault tolerance. | `RUNTIME` (proxy) — *Rust analogue: `backon`, `tower::retry`* |
| **Spring Security** (filter chain, `AuthenticationManager`, authorization rules, method security `@PreAuthorize`) | Authentication + authorization. | App security. | `RUNTIME` — *Rust analogue: `Authenticator` + `Principal` + middleware/extractors (ADR-0020); pointcut method security is hard (see doc 03 §12)* |
| **Observability — Micrometer** | Metrics facade with registries (Prometheus, OTLP). | Standard metrics. | `RUNTIME` — *Rust analogue: `metrics` crate* |
| **Observability — Tracing (Micrometer Tracing, W3C propagation)** | Distributed tracing, spans, context propagation. | Root-cause across services. | `RUNTIME` — *Rust analogue: `tracing` + `opentelemetry`* |
| **Actuator endpoints** (health, metrics, env, beans, loggers, info, mappings, threaddump) | Inspect a running app. | Ops/debugging. | `RUNTIME` |
| **Testing** — `@SpringBootTest` | Full application context in tests. | Integration tests. | `RUNTIME` |
| **Testing** — `@MockBean` / `@MockitoBean` | Replace beans with mocks. | Isolate under test. | `RUNTIME` (context replacement) |
| **Testing** — test slices (`@WebMvcTest`, `@DataJpaTest`, `@JsonTest`, …) | Boot a *partial* context. | Fast, focused tests. | `RUNTIME` (conditional autoconfig filtering) |
| **Testcontainers** | Ephemeral real dependencies (Postgres, Kafka) in Docker. | Realistic integration tests. | `RUNTIME` (tool) — *Rust analogue: `testcontainers` crate* |

---

## Priority for a Rust framework

> Verdict is opinionated, based on the translation analysis in doc 03. "Essential" = the
> framework is not recognizable without it; "Important" = needed for parity on realistic
> apps; "Optional" = can be omitted or provided by the ecosystem.

| Item | Priority | One-line justification |
|---|---|---|
| Constructor-injection DI + component registry | Essential | The entire value proposition; feasible via macros/registry. |
| Compile-time bean graph resolution | Essential | Rust's alternative to runtime reflection for wiring. |
| Stereotype-equivalent scanning (macro/registry) | Essential | Zero-config registration; `inventory`/`linkme` make it compile-time. |
| Configuration binding + precedence + profiles | Essential | 12-factor config is table stakes; `figment`/`config` cover most. |
| Web layer: routing, extractors, error mapping, middleware | Essential | A web framework must ship a coherent HTTP story (axum/tower). |
| Transactions (declarative-ish) | Essential | Data apps need correctness; explicit guard is the Rust idiom. |
| Conditional/auto-configuration (feature-gated) | Important | Starter-style composition; Cargo features + cfg. |
| Repositories / query story | Important | Spring Data JPA parity is partial; pick SQLx/SeaORM. |
| Validation | Important | Cheap win via `validator`. |
| Async/scheduling | Important | tokio gives the runtime; ergonomics to design. |
| Observability (tracing/metrics/health) | Important | `tracing` + `metrics` + a health endpoint. |
| Events (sync + transactional) | Important | Simple with channels; transactional phase is the hard part. |
| Caching abstraction | Optional | `moka` suffices; a guard wrapper is a thin layer. |
| Bean scopes beyond singleton | Optional | Most Rust services are singleton; request-scope via extractors. |
| Field/setter injection | Optional | Constructor injection is idiomatic; drop field injection entirely. |
| SpEL | Optional | Rarely essential; typed config replaces it, and security predicates stay typed Rust (ADR-0020). |
| Spring Security full parity / method security | Optional / Out of scope | **Authentication + per-handler role guards are in scope** (ADR-0020: `Principal`/`Authenticator`/JWT/JWKS, 401 vs 403); AOP pointcuts remain out of scope (see doc 03 §12). |
| AOP general pointcuts / dynamic proxies | Out of scope | No runtime proxy equivalent; replace with layers/macros. |
| Hot reload (devtools) | Out of scope | `cargo watch` + `tower-livereload` alternative. |

---

## Open Questions

1. **Bean scope model:** do we support only `singleton` + per-request data via extractors,
   or attempt `prototype`/scoped beans? Prototype has no clean Rust ownership story.
2. **"Auto-configuration" identity:** is it Cargo *features* (compile-time), a runtime
   capability registry (like a trait-object plugin list), or a hybrid? This is the single
   biggest architectural fork and is resolved in HLD.
3. **Repository abstraction:** ship a thin trait over `sqlx`/`SeaORM`, or a macro that
   generates CRUD + derived queries (closest to Spring Data JPA)?
4. **How much of Spring's *convention* (naming, starter granularity) do we mirror** vs.
   how much do we re-derive to fit Rust idioms?
5. **Observability scope:** first-class (tracing/metrics/health shipped in core) or
   opt-in feature flags?
