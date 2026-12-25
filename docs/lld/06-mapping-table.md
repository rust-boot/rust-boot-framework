# LLD — Spring concept → rust-boot equivalent (Rosetta stone)

**Purpose:** The single source of truth mapping every Spring Boot building block (from `analysis/01`) to its rust-boot equivalent, with a status and the ADR/HLD reference. This is the Rosetta stone for the whole project — consult it before claiming parity or writing new code.

**Feeds from:** `analysis/01-spring-boot-inventory.md` (source list), `analysis/03` (feasibility), HLD-01/02/03/04, ADR-0001..0026.

**Feeds into:** every other LLD and the implementation phase; used to keep scope honest and detect accidental parity-creep.

**Status legend:**

| Status | Meaning |
|---|---|
| **full** | First-class support, idiomatic Rust form |
| **partial** | Supported with reduced scope, or needs a wrapper/glue |
| **different-paradigm** | Supported, but expressed via a different mechanism (macro/type vs. runtime reflection) |
| **out-of-scope** | Deliberately not built (non-goal) |

---

## 1. Core container (IoC / DI)

| Spring feature | rust-boot equivalent | status | ref |
|---|---|---|---|
| IoC container (BeanFactory / ApplicationContext) | `AppContext` (thin runtime store) + compile-time registry | different-paradigm | ADR-0001, 0008 |
| Constructor injection | `#[component]` typed constructor | full | ADR-0003 |
| Setter injection | — dropped | out-of-scope | HLD-01 N9 |
| Field injection | — dropped | out-of-scope | HLD-01 N9 |
| Bean scope: singleton | `#[component]` default (`ComponentScope::Singleton`) | full | ADR-0003 |
| Bean scope: prototype | explicit factory fn (not a registry scope) | partial | HLD-02 §2.2 |
| Bean scope: request/session/websocket | axum extractors (no hidden scope) | different-paradigm | HLD-01 N7 |
| Stereotype scanning (`@Component`/`@Service`/`@Repository`/`@Controller`) | `#[component]`/`#[controller]` + `linkme` slices | full (different form) | ADR-0007 |
| `@Configuration` + `@Bean` | `#[auto_configure]` module / `#[config]` struct | partial | ADR-0001, HLD-02 §4 |
| `@Conditional*` family | `#[cfg(feature)]` + `backs_off_if_present` + runtime value check | partial | ADR-0001 |
| `@Profile` | `ContextBuilder::profile` (config overlays) | partial | HLD-02 §3 |
| `@Qualifier` / `@Primary` | not supported — `TypeId`-only identity; newtype wrapper for same-type multiples | out-of-scope (v1) | ADR-0008 |
| `@Lazy` | not needed (singletons eager, compile-time-ordered) | out-of-scope | HLD-02 §2 |
| `@Value` | `Config<T>::get(key)` | partial | HLD-02 §3.2 |
| `@ConfigurationProperties` | `#[config(prefix = "...")]` struct → `Arc<T>` | full | HLD-02 §3.2 |
| Spring EL (SpEL) | — typed config replaces it | out-of-scope | HLD-01 N6 |

## 2. Auto-configuration & externalized config

| Spring feature | rust-boot equivalent | status | ref |
|---|---|---|---|
| Starters (BOM aggregation) | Cargo feature groups on umbrella crate | full (different form) | ADR-0001, lld/02 §1 |
| `spring.factories` / `AutoConfiguration.imports` | `AUTOCONFIGURE_MODULES` linkme slice (core; modules in `rust-boot-autoconfigure`) | full (different form) | ADR-0007, lld/02 §2.1 |
| Condition evaluation order | descriptor `order` + name sort | partial | lld/02 §2.2 |
| `@ConditionalOnClass` | `#[cfg(feature = "...")]` | full | ADR-0001 |
| `@ConditionalOnMissingBean` | `backs_off_if_present` (TypeId-keyed, evaluated in `build()`) | shipped | ADR-0008 amendment, lld/02 §2.1 |
| `@ConditionalOnProperty` | runtime check inside compiled code | partial | ADR-0001 |
| Externalized config (yml/props/env/args) | `figment` layered providers | full | HLD-02 §3 |
| Property precedence order | 7-layer `figment` merge | full | HLD-02 §3.1, lld/02 §3 |
| Relaxed binding (full) | canonicalizer subset (kebab/snake/env) | partial | HLD-02 §3.1 |
| `spring-boot-devtools` | `cargo watch` + livereload | out-of-scope | HLD-01 N8 |
| Actuator (see §5) | `rust-boot-actuator` | full | HLD-03 §5 |

## 3. Web

| Spring feature | rust-boot equivalent | status | ref |
|---|---|---|---|
| `spring-webmvc` (Servlet) | axum + tower + tokio (async) | full (different form) | ADR-0005 |
| `spring-webflux` (Reactive) | — async-only, no reactor abstraction | out-of-scope | ADR-0005 |
| `DispatcherServlet` front controller | typed axum `Router` + tower layer stack | full (different form) | HLD-01 §5 |
| `@RequestMapping` family | `#[controller]` + `#[get]`/`#[post]`/… | full | ADR-0005, lld/03 §1 |
| Argument resolvers (`@RequestParam` etc.) | axum extractors (`Path`, `Query`, `Json`, `Form`, `HeaderMap`) | full | ADR-0005 |
| Message converters (Jackson) | serde + `Json<T>`/`IntoResponse` | full | ADR-0005 |
| Bean Validation (`jakarta.validation`) | `validator` crate + `Validated<T>` extractor | full | lld/03 §6 |
| Exception handling (`@ControllerAdvice`) | `AppError` + `IntoResponse`, plus `ProblemLayer` normalizing framework-synthesized errors (extractor rejections, 405) so one shape reaches the client | full (different form) | HLD-03 §2.1, lld/03 §5, §5.5 (increment 13) |
| RFC 7807 `ProblemDetail` | `ProblemDetail` struct; `application/problem+json` on **every** 4xx/5xx (idempotent normalization; 5xx bodies dropped, not echoed) | full | lld/03 §5, §5.5 |
| Servlet `Filter` / `OncePerRequestFilter` | `tower::Layer` | full | ADR-0005 |
| Request timeout (`server.tomcat.connection-timeout` / async request timeout) | `server.request-timeout-ms` → `RequestTimeoutLayer`: 504 `problem+json`, handler future dropped (downstream calls cancelled) | full | ADR-0025, lld/03 §10 |
| `HandlerInterceptor` | custom pre/post tower layer | partial | HLD-03 §2 |
| CORS (`@CrossOrigin`) | `tower-http::cors::CorsLayer` | full | HLD-03 §2 |
| Multipart | `axum::extract::Multipart` | partial | ADR-0005 |
| Static content / resource handling | `tower-http::services::ServeDir` | partial | ADR-0005 |
| Security filter chain | `require_authenticated` middleware (`Authenticator` → `Principal` in request extensions) + `Principal`/`RequireAuth`/`CurrentUser` extractors (`rust-boot-security`) | full (different form) | HLD-03 §2.2, ADR-0020, ADR-0022 |
| Authentication (JWT/JWKS) | `JwtAuthenticator` (feature `jwt`; `jwks-url` under `jwt-jwks`): alg allow-list, `none` rejected, exactly one key source (`jwks-url` \| `public-key` \| `secret`), 401 on failure | full | ADR-0020, LLD-09 §4 |
| Browser session login (`HttpSession` / Spring Session) | `SessionStore` + `SessionManager`/`SessionAuthenticator` (feature `session`): opaque `HttpOnly` cookie, rotation on login, server-side revocation; in-memory store shipped, persistent store behind the same trait | full (in-memory) | ADR-0022, LLD-09 §8 |
| CSRF (`CsrfFilter` / `CookieCsrfTokenRepository`) | `CsrfGuard` + `require_csrf`: double-submit cookie vs `X-CSRF-Token` on unsafe methods, constant-time compare, stateless `Authorization`/`X-API-Key` bypass, 403 | full | ADR-0022, LLD-09 §8.3 |
| OAuth2/OIDC login (`oauth2Login`) | — not shipped; `Authenticator` is the extension point | deferred | ADR-0020, LLD-09 §7 |
| Method security `@PreAuthorize` (per handler / per method) | `#[pre_authorize("isAuthenticated()" \| "hasAnyRole(…)")]` on a `#[controller]` route (compile-time parsed, per-route `route_layer`) or on any function/method body (`require_principal()` + `Requirement::check`, ADR-0020 amendment), or the `RequireAnyRole<R: RoleSet>` extractor / `principal.has_any_role(&[…])`; an authenticated request lacking the role is 403 | partial (handlers + annotated methods) | ADR-0020, LLD-09 §3.1/§3.2, HLD-03 §2.2 |
| Method security pointcuts | — no runtime proxies/pointcut matching; out of scope | out-of-scope | HLD-01 N5, N2 |

## 4. Data

| Spring feature | rust-boot equivalent | status | ref |
|---|---|---|---|
| `spring-data-jpa` repositories | `CrudRepo<E>` trait + generic `SeaCrudRepo<E>` (6a); `#[sea_repository]` (6b) | partial | ADR-0004, lld/04 §3 |
| Query derivation (`findByEmail`) | `#[finders]` macro (SeaORM-side) | partial | ADR-0004 |
| Specifications / Criteria API | SeaORM `Select`/`QueryFilter` (no wrapper) | partial | ADR-0004 |
| `@Transactional` | `TxState<D>` guard (supported, 6a) + `#[transactional]` (experimental, 6b) | partial | ADR-0002, 0009, 0015 |
| Connection pooling (HikariCP) | `sqlx`/SeaORM pool (via `DataAccess::Pool`) | full | ADR-0004 |
| Flyway / Liquibase | `sea-orm-cli` / `sqlx migrate` behind config flag | full | HLD-03 §3.3, lld/04 §4 |
| Hibernate lazy loading / dirty checking | — explicit/eager loading, N+1 documented | out-of-scope | HLD-01 N3 |
| Caching (`@Cacheable`/`@CacheEvict`) | `rust-boot-cache`: `Cache`/`CacheManager`/`CacheExt`, simple default + `moka`/`redis`/`valkey` providers | partial (programmatic shipped; annotations deferred) | ADR-0028, lld/10 |
| `@PersistenceContext` / EntityManager | `DataAccess::begin` + `&mut Tx` | different-paradigm | ADR-0010 |

## 5. Cross-cutting

| Spring feature | rust-boot equivalent | status | ref |
|---|---|---|---|
| AOP (aspects, pointcuts, proxies) | — layers/guards/macros replace it | out-of-scope | HLD-01 N2 |
| Scheduling (`@Scheduled`) | `tokio-cron-scheduler` + manual loops (optional) | partial | analysis-03 |
| Async (`@Async`) | `tokio::spawn` / `BootTask::spawn` | full | ADR-0009 |
| Events (`ApplicationEvent`/`@EventListener`) | `tokio::sync::broadcast` (optional) | partial | analysis-03 |
| Transactional events (`@TransactionalEventListener`) | tx-guard commit/rollback hook (optional) | partial | analysis-02 §8 |
| Retry (`@Retryable`) | `tower::retry` / `backon` (optional) | partial | analysis-03 |
| Micrometer (metrics) | `metrics` + `metrics-exporter-prometheus` | full | HLD-03 §5 |
| Micrometer Tracing / W3C propagation | `tracing` + `opentelemetry` (W3C) | full | ADR-0006 §5, lld/08 |
| Kafka/AMQP `MessageHeaderExtractor`/`Interceptor` | `MessageHeaders: ContextCarrier` + `publish_headers`/`consume_context` (credentials impossible both ways); `LoopbackBus` dummy; broker adapters specified in ADR-0031/HLD-06/LLD-12 (proposed): `MessageTransport`, capabilities, ack modes, retry/DLQ, provider selection | partial (contract shipped; broker adapters designed, not yet implemented) | ADR-0006, ADR-0031, HLD-04 §7, HLD-06, lld/08 §4, lld/12 |
| Actuator endpoints | `rust-boot-actuator` — `/actuator/{health,info,metrics,env,components}` (`/beans` renamed: Rust vocabulary is components; `/loggers` deferred) | full (loggers excepted) | HLD-03 §5.2, lld/05 |
| `RequestContextHolder` / MDC | task-local `CURRENT_CONTEXT` + span fields | full (different form) | ADR-0006 |
| `RestTemplate`/`WebClient` interceptors | `BootHttpClient` + propagation policy (built-in concerns: correlation/trace/attrs/bearer; no arbitrary user-interceptor hook) | partial | ADR-0006, lld/07 |
| `RestTemplate`/`WebClient` connection settings (timeouts, pool, keep-alive) | `http-client.*` (`HttpClientSettings`: timeout/connect/read, pool, TCP, HTTP/2 keep-alive, protocol, redirects, referer, UA) | partial (TLS/proxy stay programmatic) | ADR-0026, lld/07 §6 |
| Multiple `RestClient` beans with `@Qualifier` | `HttpClients` registry (`http-client.clients.<name>`, `clients.get(name)`) | different-paradigm (runtime map, not beans) | ADR-0026, lld/07 §6 |
| Spring Security (full parity / method security) | middleware + extractors; method security out of scope | partial/out-of-scope | HLD-01 N5 |
| Testing `@SpringBootTest` | `TestApp::new().build()` (isolated config) + `TestServer` over the real layered router | full | HLD-03 §6.1, lld/03 §9 |
| Testing `@MockBean` | `TestApp::replace::<T>` / `replace_dyn::<dyn Tr + Send + Sync>` + `mockall` (re-exported) | full (different form) | HLD-03 §6.1, ADR-0019 |
| Testing test slices (`@WebMvcTest`) | `TestApp::web_slice()` / `web_slice_to(&[name])` — descriptor-graph prune + subset mount | full (different form) | HLD-03 §6.1 |
| Testing slices (`@DataJpaTest`) | persistence slice + in-memory DB helper in `rust-boot-test` | **deferred** (harness carries no data deps; 6b) | HLD-03 §6.1 |
| Testcontainers | `testcontainers` crate | full | HLD-03 §6 |

## 6. Explicit non-goals (repeated for emphasis)

| Spring feature | Why out of scope |
|---|---|
| Runtime reflection / dynamic proxies | Rust has neither (ADRs 0001/0003) |
| General AOP pointcuts | no proxy/runtime codegen (HLD-01 N2) |
| Hibernate lazy-loading / dirty-checking | no Rust ORM maintains it (HLD-01 N3) |
| actix-web / multi-framework abstraction | axum+tower+tokio committed (ADR-0005) |
| SpEL | typed config replaces it (HLD-01 N6); security predicates are Rust (`has_any_role`), not runtime expressions (ADR-0020) |
| Hot reload (devtools) | `cargo watch` (HLD-01 N8) |
| Field/setter injection | constructor-only (HLD-01 N9) |

---

## 7. Proposed / open decisions

- **`@Primary` / `@Qualifier` fidelity** — **resolved (v1)**: `TypeId`-only identity; no qualifier UX. Multiple same-type beans require a newtype wrapper (ADR-0008 amendment, 2026-11-23). Rationale: the common case is one-bean-per-type; a string key adds a cross-crate sync burden for a rare case.
- **Caching, scheduling, events, retry status** — **proposed** "partial/optional" (not in the v1 core starter surface). Rationale: these are "Important/Optional" per analysis-01's priority table; shipping them as documented recipes over mature crates beats framework-level APIs that would need their own ADRs.
- **Multipart / static content** — **provisional** "partial" via raw axum; no `#[controller]` sugar for either in v1. Rationale: rarely the differentiator; the escape-hatch router (`lld/03 §1.1`) already covers them.
- **Row/entity-level security guards** — **open** (analysis-03 §12 lists "row/entity-level guards as types" as in-scope but un-specified). No type has been proposed; it should get its own LLD section or ADR before code.
