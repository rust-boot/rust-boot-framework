# How Spring Boot Does It at Runtime — Mechanism Analysis

**Purpose:** Explain, mechanism by mechanism, *how* Spring Boot achieves its magic
under the hood. Understanding the runtime substrate matters because **Rust has no
runtime reflection** — every Spring technique must either be replaced by a compile-time
Rust analogue, re-expressed with trait objects/generics, or explicitly abandoned. This
doc pairs with `01-spring-boot-inventory.md` (the *what*) by providing the *how* and a
feasibility verdict for each mechanism.

**Feeds into:** `03-rust-translation-challenges.md` (which turns these verdicts into
design options), and later `docs/hld/01-architecture-overview.md`.

---

## 1. Classpath scanning & bean registration

**How Spring does it:** `@ComponentScan` (implied by `@SpringBootApplication`) walks the
classpath rooted at the application package. For each `.class` it uses the ASM bytecode
reader to read class-level annotations **without loading the class** (loading every class
would be slow and would trigger static initializers). Classes bearing `@Component` /
`@Service` / `@Repository` / `@Controller` / `@Configuration` become `BeanDefinition`
objects — metadata (class name, scope, dependencies, qualifiers) held in a registry
before any object exists. Autoconfig classes are found the same way via
`META-INF/spring/*.AutoConfiguration.imports` resources on the classpath.

**Language feature depended on:** classloader + bytecode metadata parsing (ASM) +
reflection (`java.lang.annotation`).

**Achievable in Rust?** **Yes — via compile-time registration, not runtime scanning.**
Rust cannot enumerate crates/items at runtime. The idiomatic replacement is a
distributed-slice crate (`inventory`, `linkme`, `ctor`) where a `#[derive(Component)]` /
`#[component]` proc macro emits a static registration entry that the linker collects into
a global table. The macro can also inspect the type at compile time and emit *typed
metadata* (constructor parameter types) — something Spring only recovers at runtime
through reflection. Net result: what Spring does lazily at startup, Rust does eagerly and
type-safely at compile time.

```rust
// illustrative only — not an implementation decision
#[component]                 // macro emits: inventory::submit!(ComponentDef::of::<Foo>())
struct Foo { db: Arc<Db> }
```

## 2. Dependency injection & circular dependency resolution

**How Spring does it:** After building `BeanDefinition`s, the container instantiates
singletons in dependency order (a topological sort). A field/setter-injected cycle is
tolerated via the **three-level cache** (singleton factories → early references →
singleton objects). When bean A depends on B and B depends on A, Spring creates A's
*early reference* (the raw, not-yet-fully-populated object) and exposes it so B can be
finished, then finishes A. This is why field/setter injection can have cycles but
constructor injection cannot. With `@Lazy`, a proxy is injected instead of the real bean,
breaking cycles by deferring.

**Language feature depended on:** reflection + mutable object graph + proxies.

**Achievable in Rust?** **Partially — compile-time cycle detection is the strong suit;
runtime cycles are the hard part.** Rust's ownership model makes the "early reference"
trick essentially impossible for a shared mutable object — you cannot hand out a
half-initialized `&mut` or `Arc` and finish it later under the borrow checker. The
realistic Rust answer is: (a) resolve the wiring graph **at compile time** via the
macro-generated registry, rejecting cycles at compile time (a *better* experience than
Spring's silent runtime tolerance), and (b) for legitimate cycles use `Arc<Mutex/RwLock>`
lazy initialization or explicit `Arc`-based late binding. See doc 03 §2.

## 3. Proxy-based AOP

**How Spring does it:** When a bean has AOP advice (`@Transactional`, `@Async`,
`@Cacheable`, custom aspects), Spring does **not** instantiate the concrete class
directly. It creates a proxy:

- **JDK dynamic proxy** — implements the bean's interfaces; only interface methods can be
  advised. Based on `java.lang.reflect.Proxy`.
- **CGLIB** — generates a *subclass* at runtime via bytecode generation (ASM); can advise
  concrete classes and even `final`-method-adjacent behavior (though not `final` methods).

The proxy intercepts every call, runs the advice chain (before/around/after), and then
delegates to the real target. **Self-invocation pitfall:** calling another advised method
via `this` (inside the class) bypasses the proxy, so the advice silently does not apply —
a classic Spring gotcha. Spring's `@Transactional` therefore relies entirely on the proxy
being on the *outside* of every reference.

**Language feature depended on:** reflection-based proxies or runtime bytecode generation
(CGLIB/ASM).

**Achievable in Rust?** **Not as a general mechanism — replace with structured
alternatives.** Rust has no runtime code generation and no interface auto-proxying.
Options: (a) drop the interception model and make cross-cutting concerns *explicit* (a
transaction guard type, a `#[instrument]`-style macro for tracing), (b) use the
middleware/tower-layer pattern for request-scoped concerns, (c) limited compile-time
advice via proc macros that *rewrite the function body* to wrap it (e.g., a
`#[transactional]` macro that expands to `tx.guard(|...| ...)`). The self-invocation
pitfall disappears when there is no proxy to bypass, but so does "free" AOP. See doc 03
§§4, 12.

## 4. Auto-configuration

**How Spring does it:** Auto-configuration classes are ordinary `@Configuration` classes
listed in `META-INF/spring/...AutoConfiguration.imports`. At startup they are evaluated in
a deterministic order: Spring sorts them by `@AutoConfigureBefore`/`@AutoConfigureAfter`
plus class-name ordering, then evaluates `@Conditional` gates in phases
(`@ConditionalOnClass` first — cheap, then bean presence, then property). Each
autoconfig class typically declares `@Bean` methods that are only registered if all
conditions pass. The **"starter"** jars are not code — they are Maven/Gradle dependency
aggregators that pull in a library *and* its corresponding autoconfig module.

**Language feature depended on:** classloader resource discovery + runtime condition
evaluation.

**Achievable in Rust?** **Partially — re-imagined as compile-time composition.** Rust has
no classpath; "is library X present" is answered by **Cargo features and `#[cfg]`**, and
"is a user bean of type T already defined" can be answered at *compile time* by the
component registry (a type-level uniqueness check a proc macro can perform). The starter
concept maps to **Cargo feature flags** that pull in optional dependencies. The deep
question is whether "auto-configuration" becomes (a) purely compile-time (features +
cfg-gated config structs), (b) a runtime capability registry (trait objects contributed
by plugins), or (c) both. Resolved in HLD; options enumerated in doc 03 §8.

## 5. Externalized configuration binding

**How Spring does it:** Property values are merged from a fixed, ordered set of
`PropertySource`s into a single `Environment`, then bound to `@ConfigurationProperties`
POJOs through a `ConversionService` + `Binder`.

**Full property source precedence order (highest wins):**

1. Devtools `~/.spring-boot-devtools.properties`
2. `@TestPropertySource` (tests)
3. `properties` attribute on `@SpringBootTest`
4. Command-line arguments (`--server.port=8080`)
5. `SPRING_APPLICATION_JSON` (inline JSON in an env var / system property)
6. `ServletConfig` init params / `ServletContext` init params
7. JNDI attributes (`java:comp/env`)
8. Java System properties (`-Dserver.port=...`)
9. OS environment variables (`SERVER_PORT`)
10. `RandomValuePropertySource` (`random.*`)
11. Profile-specific `application-{profile}.yml` / `.properties` **outside** the jar
12. Profile-specific `application-{profile}.yml` / `.properties` **inside** the jar
13. `application.yml` / `application.properties` **outside** the jar
14. `application.yml` / `application.properties` **inside** the jar
15. `@PropertySource` annotations on `@Configuration` classes
16. Default properties from `SpringApplication.setDefaultProperties(...)`

**Relaxed binding** canonicalizes property names before matching: `my-service.url`,
`myServiceUrl`, `MYSERVICE_URL`, `my_service_url`, and `my.service.url` all bind to a
POJO field `myService.url` (kebab → camel, case-insensitive, `_`/`.` equivalence). The
`ConversionService` then coerces strings to typed values (durations, sizes, enums, lists).

**Language feature depended on:** reflection (POJO field discovery), a runtime
conversion registry, runtime property merging.

**Achievable in Rust?** **Yes — with `serde` + a config crate, minus relaxed binding's
extremes.** `figment` (built on `serde`) provides layered providers (env, file, defaults)
and a precedence merge that closely mirrors Spring. `config-rs` offers similar layered
merging; `envy` binds env vars directly to structs. Type coercion is compile-time via
serde. Relaxed binding (case-insensitive multi-style keys) is *partially* reproducible
via serde aliases / custom deserializers, but the full kebab/snake/camel/env unification
must be hand-built or constrained. See doc 03 §7.

## 6. DispatcherServlet request lifecycle

**How Spring does it:** every HTTP request flows through one `service()` method:

1. **Filter chain** (Security, CORS, encoding, `OncePerRequestFilter`s) runs around the
   whole dispatch.
2. **Handler mapping** — `HandlerMapping` implementations match the request to a
   `HandlerExecutionChain` (handler + interceptors). `@RequestMapping` metadata is
   pre-computed into mappings at startup.
3. **Handler adapter** — the `HandlerAdapter` knows how to invoke the matched handler
   (controller method).
4. **Argument resolution** — `HandlerMethodArgumentResolver`s convert request parts
   (path vars, query, body, headers) into typed method parameters; a `WebDataBinder` +
   `ConversionService` performs the actual coercion.
5. **Validation** — `@Valid` triggers Bean Validation before/at binding.
6. **Invocation** — the method is reflectively invoked.
7. **Return-value handling** — `HandlerMethodReturnValueHandler` decides: `@ResponseBody`
   → message converter (Jackson) writes the response; a view name → `ViewResolver`
   renders a template; `ResponseEntity` → status + headers + body.
8. **Exception resolution** — a thrown exception bubbles to
   `HandlerExceptionResolver`s; `@ControllerAdvice`/`@ExceptionHandler` pick the most
   specific handler, produce `ProblemDetail`/response, and set the status.
9. **Render/complete** — interceptors' `afterCompletion`, response flush.

**Language feature depended on:** reflection (method metadata, invocation), dynamic
dispatch on return types.

**Achievable in Rust?** **Yes — as a typed pipeline, not reflection.** Every step maps to
an existing Rust idiom: filter chain → `tower::Layer`; handler mapping → static routing
tables (axum's `Router` / a macro-generated table); argument resolution → axum
**extractors** (compile-time `FromRequestParts`/`FromRequest` impls); body binding →
serde; validation → `validator`; return handling → `IntoResponse`; exception resolution →
a typed error type + a middleware/`IntoResponse` mapping layer. The pipeline is
*simpler* in Rust because the type system resolves what Spring does with runtime
dispatch. See doc 03 §9.

## 7. JPA / Hibernate integration

**How Spring does it:** `@PersistenceContext` injects an `EntityManager` proxy that is
**transaction-scoped** — each `EntityManager` is bound to the current transaction/thread
and participates in the `EntityManagerFactory`-level persistence context. Inside a
`@Transactional` method, Hibernate's persistence context tracks loaded entities; at flush
time it **dirty-checks** them (compares current state against the loaded snapshot) and
issues UPDATEs. **Lazy loading** works because a proxy/collection wrapper holds a
reference to the still-open session; accessing a lazy association after the session
closes throws the infamous `LazyInitializationException`. Spring's
`OpenEntityManagerInView` (session-per-request) keeps the session open for the whole
request to defer this failure to render time.

**Language feature depended on:** runtime proxies (lazy collections), reflection (mapping
of columns to fields), bytecode instrumentation (optional field-access enhancement).

**Achievable in Rust?** **Partially — as an explicit model, not a transparent one.**
There is no Hibernate in Rust. `Diesel` (compile-time typed queries), `SeaORM`
(Entity-oriented, async), and `sqlx` (compile-time-checked SQL) each cover slices of what
JPA gives, but **none provide lazy loading or dirty checking** — relationships must be
loaded eagerly or manually, and updates are explicit. See doc 03 §6.

## 8. Event publishing

**How Spring does it:** `ApplicationEventPublisher.publishEvent(...)` synchronously
dispatches to all `@EventListener` methods registered for that event type (resolved via
generic type info at runtime). Execution is **synchronous and on the caller's thread** by
default — a slow listener blocks the publisher. `@Async` listeners run on a separate
pool. `@TransactionalEventListener` binds the listener to the transaction lifecycle with
phases: `BEFORE_COMMIT`, `AFTER_COMMIT` (default), `AFTER_ROLLBACK`, `AFTER_COMPLETION` —
so the listener fires only if the surrounding transaction commits/rolls back (used for
outbox, cache eviction, audit).

**Language feature depended on:** reflection (event type erasure via generics + listener
discovery), thread/transaction binding.

**Achievable in Rust?** **Mostly yes.** Sync/async pub-sub maps directly to
`tokio::sync::broadcast` or `event-listener`. The *hard* part is
`@TransactionalEventListener` semantics — firing only on commit/rollback requires hooking
the transaction outcome, which is straightforward if transactions are an explicit guard
type (see doc 03 §4) but awkward if the transaction is implicit. This is a candidate for a
deliberately small, explicit API rather than magic.

---

## Cross-mechanism feasibility summary

| Mechanism | Spring substrate | Rust feasibility | Rust via |
|---|---|---|---|
| Classpath scan / bean registration | Classloader + ASM + reflection | ✅ Full (different form) | Proc macros + `inventory`/`linkme` |
| DI graph wiring | Reflection + 3-level cache | ✅ Full (compile-time) | Macro-generated registry, type-level graph |
| Circular deps (runtime tolerance) | Early-reference cache | ⚠️ Partial | Compile-time rejection + `Arc` late-binding |
| Proxy AOP | JDK proxy / CGLIB | ❌ Out of scope (general) | Layers, guard types, body-rewriting macros |
| Auto-configuration | Classpath resources + conditions | ⚠️ Partial (re-imagined) | Cargo features + `cfg` + type registry |
| Config binding + precedence | Reflection + conversion service | ✅ Full (minus relaxed extremes) | `serde` + `figment`/`config` |
| DispatcherServlet pipeline | Reflection dispatch | ✅ Full (typed) | axum + tower + extractors + `IntoResponse` |
| JPA/Hibernate | Proxies + bytecode + dirty check | ⚠️ Partial | `sqlx`/`SeaORM`/`Diesel`, explicit model |
| Events | Reflection + generics | ✅ Mostly | `broadcast`/`event-listener` |
| Transactional events | Transaction binding | ⚠️ Partial | Explicit transaction guard hook |

---

## Open Questions

1. **Compile-time graph resolution is attractive but restrictive** — how do we support
   *plugin/extension* beans that a downstream crate contributes, where the full graph is
   only known after linking? (This forces a decision between `linkme`-style
   distributed registration and a runtime registry.)
2. **"Auto-configuration" as features vs. runtime registry** — can `cfg`-gated config
   structs express `@ConditionalOnMissingBean` (back off if the *user* already defined a
   bean), or does that require a runtime check?
3. **Transaction guard ergonomics** — can a `#[transactional]` macro wrap `async fn`
   bodies without fighting the borrow checker across `.await` points (see doc 03 §4)?
4. **Config relaxed binding** — which subset (kebab/camel/env unification) do we commit
   to, and do we extend `figment` or write a small canonicalizer?
5. **Event ordering** — Spring's listener order (`@Order`) and sync-by-default behavior:
   do we preserve sync dispatch (blocking) or go async-first, and what ordering guarantees
   do we give?
