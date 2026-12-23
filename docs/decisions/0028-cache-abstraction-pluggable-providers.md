# 0028. Cache abstraction with pluggable providers (simple, Moka, Redis, Valkey)

- **Status:** accepted
- **Date:** 2026-12-23
- **Builds on:** ADR-0001 (auto-configuration is compile time; "starter" = feature group), ADR-0007 (`linkme` registration), ADR-0008 (`TypeId`-only DI), ADR-0014 (fail-fast startup), ADR-0019 (trait-object DI seam).
- **Solves:** [issue #6](https://github.com/rust-boot/rust-boot-framework/issues/6) — "Caches like redis, moka, etc. should be supported as providers".

## Context

Spring Boot's cache support is three layers: a small abstraction (`Cache` /
`CacheManager`), a starter that pulls it in (`spring-boot-starter-cache`), and
auto-configuration that picks a provider from `spring.cache.type` (simple,
Caffeine, Redis, …), backing off when the application defines its own
`CacheManager`.

rust-boot has no cache abstraction at all today. The only cache-shaped code in
the tree is incidental and private:

- `JwksCache` in `rust-boot-security/src/jwt.rs` (TTL + single-flight for JWKS);
- the CORS `Access-Control-Max-Age` preflight cache (a header, no storage);
- a `CacheConfig` test fixture in `rust-boot-macros/tests/config.rs`.

So every application that needs caching re-invents the same few pieces:
a key namespace, TTL handling, a bounded in-memory map, and (if it talks to
Redis) connection management. The framework should own that vocabulary the same
way `rust-boot-data` owns the data boundary.

Two constraints shape the design:

1. **Auto-configured components are sync-constructible.** `AppContext::build()`
   is sync (`AutoConfigureFn = fn(&mut ContextBuilder, &Config)`), so a
   provider that needs async I/O at construction (Redis, Valkey) cannot connect
   during auto-configuration. The data layer already resolves this by keeping
   pools in `ContextBuilder::register`; a cache manager wants to be usable from
   plain `#[component]` graphs without that ceremony.
2. **A cache is an interface, not a library.** Applications must be able to
   swap the provider without touching call sites, and to register their own
   implementation without fighting the framework.

## Decision

### 1. One abstraction crate: `rust-boot-cache`

`rust-boot-cache` is the boundary crate (the `rust-boot-data` analogue). No
`rust-boot-starter-cache` **crate** is created: per ADR-0001 a starter is a
feature group, so the cache starter is the umbrella `rust-boot-framework`
feature `cache` that turns on `rust-boot-cache` + the autoconfigure module.
Provider selection is a Cargo feature on the boundary crate, not a separate
crate per backend, because the providers are thin adapters sharing one manager
and one config type (unlike data, where each ORM brings its own pool/transaction
types).

```text
rust-boot-cache                 Cache, CacheManager, CacheExt, config, providers
  features: default = ["simple"], moka, redis, valkey
rust-boot-autoconfigure         cache module: reads cache.* and registers the manager
rust-boot-framework            feature `cache` (+ `cache-moka`/`cache-redis`/`cache-valkey`)
```

### 2. Object-safe async traits, byte-valued

The DI store resolves trait objects (`Arc<dyn CacheManager + Send + Sync>`),
so both traits are object-safe. Values are bytes at the boundary; typed access
is an extension trait so the object-safe core stays provider-agnostic.

```rust
#[async_trait]
pub trait Cache: Send + Sync {
    fn name(&self) -> &str;
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError>;
    async fn put(&self, key: &str, value: Vec<u8>, ttl: Option<Duration>) -> Result<(), CacheError>;
    async fn evict(&self, key: &str) -> Result<bool, CacheError>;
    async fn clear(&self) -> Result<(), CacheError>;
}

pub trait CacheManager: Send + Sync {
    fn cache_names(&self) -> Vec<String>;
    fn cache(&self, name: &str) -> Arc<dyn Cache>;
    async fn warm_up(&self) -> Result<(), CacheError> { Ok(()) }
    async fn close(&self) {}
}
```

`CacheExt` adds `get_json` / `put_json` / `get_or_load` over
`serde::{Serialize, DeserializeOwned}` for every `Cache` (including
`dyn Cache`). The core traits stay free of serde bounds and generic methods.

Why `Result` even for in-memory caches: a uniform signature lets an
application (or the `get_or_load` helper) treat every provider the same, and
remote providers genuinely fail. `get_or_load` is deliberately
**fail-open**: a cache error is logged and the loader still runs, because
caching is an optimization, not a correctness boundary.

`CacheManager::cache(name)` creates a cache on demand rather than erroring on
an unknown name: every provider can namespace keys by cache name, and dynamic
creation is what makes `cache.cache-names` an eager-warm convenience instead
of a hard requirement.

### 3. Provider matrix

| `cache.type` | Feature | Backend | Notes |
|---|---|---|---|
| `simple` (default) | built in | `RwLock<HashMap>` | Dependency-free, bounded by `simple.max-entries`, lazy per-entry TTL. No LRU (documented). |
| `moka` | `moka` | `moka::future::Cache` | Size-aware eviction + TTL/TTI; Moka is not used for the default provider so the framework has no mandatory third-party cache. |
| `redis` | `redis` | `redis` crate (`ConnectionManager`) | Async, reconnecting pool; namespace prefix. |
| `valkey` | `valkey` | `valkey-glide` `GlideClient` | Official Valkey client; namespace prefix. |
| `none` | built in | `NoOpCache` | Spring's `spring.cache.type=none`: caching disabled but `CacheManager` still injectable. |

Redis is served by the maintained [`redis`](https://crates.io/crates/redis)
(redis-rs) crate, not the 2021-era `redis_rs` linked from the issue (last
release 0.9.0, abandoned). Valkey uses the official
[`valkey-glide`](https://crates.io/crates/valkey-glide) crate as requested.

### 4. Auto-configuration backs off; remote connections are lazy

`rust-boot-autoconfigure` gains a `cache` module with
`AutoConfigureModuleDescriptor` order 150 (before http-client 200):

- `backs_off_if_present = [condition::<dyn CacheManager + Send + Sync>()]` — an
  application-registered manager always wins.
- `provides = [condition::<dyn CacheManager + Send + Sync>()]`.
- The register step binds `cache.*` and builds the manager selected by
  `cache.type`; a type whose Cargo feature is not compiled in is a startup
  `ContextError::Config`, not a silent fallback.
- `simple`, `moka` and `none` are fully constructed synchronously. Redis and
  Valkey construct their client config synchronously and open the connection
  lazily on first use (`tokio::sync::OnceCell`), so auto-configuration stays
  within its sync contract and a down server does not break startup. A failed
  connect is retried on the next operation; `warm_up()` is the eager hook for
  applications that want fail-fast.

This is the deliberate difference from datasources: a cache must degrade, a
database must not.

### 5. Config shape (`cache.*`, Spring's `spring.cache.*` analogue)

```yaml
cache:
  type: simple          # simple | moka | redis | valkey | none
  cache-names: [users, sessions]   # eagerly created; any other name is created on demand
  default-ttl-secs: 300
  simple:
    max-entries: 10000
    ttl-secs: 300
  moka:
    max-capacity: 10000
    ttl-secs: 300
    tti-secs: 60
  redis:
    url: "redis://127.0.0.1:6379"
    prefix: "rb"
    ttl-secs: 300
  valkey:
    url: "valkey://127.0.0.1:6379"
    prefix: "rb"
    ttl-secs: 300
```

Credentials come from the URL (normally an environment variable) or
`redis.username` / `redis.password` (`SecretString`). Keys are namespaced
`<prefix>:<cache-name>:<key>`, so two caches never collide and `clear()`
only deletes its own namespace (via `SCAN` + `DEL`, never `FLUSHDB`).

### 6. Declarative annotations are deferred

Spring's `@Cacheable` / `@CachePut` / `@CacheEvict` are proxy/AOP features.
rust-boot has no runtime proxies (HLD-01 N1/N2); a body-rewriting macro cannot
reach the DI store from an arbitrary method, so it would need ambient state
that the framework does not have. v1 ships the programmatic seam
(`CacheManager`/`Cache`/`CacheExt`), which is exactly what such a macro would
compile down to. A `#[cacheable]` macro is a follow-up requiring its own ADR.

## Alternatives considered

- **A `rust-boot-starter-cache` crate.** Rejected: starters are feature groups
  here (ADR-0001); a starter crate would duplicate the umbrella's job and add a
  name the rest of the workspace does not use.
- **Separate provider crates** (`rust-boot-cache-redis`, …). Rejected for v1:
  the providers share one manager/config and carry no framework-specific types
  of their own; features keep the dependency tree honest. Can be split later
  without changing the public traits.
- **Generic `Cache<K, V>` trait.** Rejected: DI resolves trait objects, and
  generic methods make a trait non-object-safe. Bytes + a serde extension
  trait keeps both worlds.
- **Sync trait.** Rejected: Redis/Valkey are async; a sync facade would force
  `block_on` inside the runtime or a thread pool per call.
- **Moka as the default in-memory provider.** Rejected: the framework's
  default should have no mandatory third-party cache dependency; Moka is one
  opt-in provider, and the simple provider stays honest about its limits.
- **Eager Redis connection at startup.** Rejected: violates the
  sync-constructible auto-configure contract, and a cache outage must not stop
  the application.
- **`@Cacheable`-style macros now.** Rejected for v1 (see §6); no ambient
  component access exists to make them correct.

## Consequences

**Easier:**
- One `Arc<dyn CacheManager>` injection point; switching provider is a config
  and Cargo feature change, not a code change.
- The same code runs against in-memory, Moka, Redis and Valkey.
- Typed caching without each call site writing serde boilerplate.

**Harder / trade-offs:**
- The cache trait is byte-oriented; typed ergonomics live in `CacheExt`.
- The simple provider has no LRU and is not a high-concurrency cache; Moka is
  the answer for that.
- Remote providers connect lazily: the first request after a server restart
  pays the connect latency, and misconfiguration surfaces on first use (or at
  `warm_up`) rather than at startup.
- `valkey-glide 0.10` declares `rust-version = 1.94.1` (workspace MSRV is
  1.94.0) and is young (4 releases); it is opt-in behind `cache-valkey`, so the
  default MSRV and build stay unaffected. Revisit if it becomes a maintenance
  burden.
- No declarative annotations yet; no cache metrics/actuator endpoint yet.

**Normative rules (do not regress):**
1. `Cache`/`CacheManager` remain object-safe and provider-agnostic; providers
   never leak their backend types into the boundary.
2. Auto-configuration backs off when the application registers
   `dyn CacheManager`; provider features are compile-time, `cache.type` is
   runtime, and a mismatch is a startup error.
3. A cache failure never turns into an application failure through
   `CacheExt::get_or_load`; direct trait calls still surface the error.
4. `clear()` is namespace-scoped; no provider may flush the whole server.
5. Values are opaque bytes at the boundary; serialization is the application's
   choice through the extension trait.

## Related

- ADR-0001: starter = feature group (why no starter crate).
- ADR-0007/0008/0019: linkme registration, TypeId DI, trait-object seam.
- ADR-0014: startup validation for config errors.
- LLD-10 `docs/lld/10-rust-boot-cache.md`, HLD-03 §5.4.
- Spring Boot caching: <https://docs.spring.io/spring-boot/reference/io/caching.html>.
