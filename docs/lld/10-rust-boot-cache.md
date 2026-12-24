# LLD — rust-boot-cache

**Purpose:** Specify the cache boundary (`Cache`, `CacheManager`, serde
`CacheExt`), the `cache.*` configuration model, the four providers (simple
in-memory, Moka, Redis, Valkey) plus the no-op manager, and the
auto-configuration that registers exactly one `dyn CacheManager`.

**Feeds from:** HLD-01 §3, HLD-03 §5.4, ADR-0028, ADR-0001, ADR-0008,
ADR-0014, ADR-0019.

**Feeds into:** `lld/02` (autoconfigure module), `lld/06` (mapping table),
`lld/10` in the ADR index.

---

## 1. Crate layout and public API

```text
rust-boot-cache/src/
├── lib.rs        re-exports + crate docs
├── cache.rs      Cache, CacheManager, CacheExt
├── config.rs     CacheConfig + provider sub-configs (prefix "cache")
├── error.rs      CacheError
├── manager.rs    DefaultCacheManager + CacheFactory
└── providers/
    ├── mod.rs
    ├── simple.rs     SimpleCache / SimpleCacheFactory        (always)
    ├── noop.rs       NoOpCacheManager                        (always)
    ├── moka.rs       MokaCache / MokaCacheFactory            (feature "moka")
    ├── redis.rs      RedisCache / RedisCacheFactory          (feature "redis")
    └── valkey.rs     ValkeyCache / ValkeyCacheFactory        (feature "valkey")
```

```rust
// lib.rs (public surface)
pub use cache::{Cache, CacheExt, CacheManager};
pub use config::{
    CacheConfig, CacheProvider, MokaCacheConfig, RedisCacheConfig, SimpleCacheConfig,
    ValkeyCacheConfig,
};
pub use error::CacheError;
pub use manager::{CacheFactory, DefaultCacheManager};
pub use providers::{NoOpCacheManager, SimpleCache, SimpleCacheFactory};

#[cfg(feature = "moka")]
pub use providers::{MokaCache, MokaCacheFactory};
#[cfg(feature = "redis")]
pub use providers::{RedisCache, RedisCacheFactory};
#[cfg(feature = "valkey")]
pub use providers::{ValkeyCache, ValkeyCacheFactory};
```

Cargo features:

```toml
[features]
default = ["simple"]
simple = []
moka = ["dep:moka"]
redis = ["dep:redis"]
valkey = ["dep:valkey-glide"]
```

`simple` is a named feature even though it is default, so
`default-features = false` leaves the crate with only the traits and the
no-op manager.

## 2. Traits

```rust
// cache.rs
#[async_trait]
pub trait Cache: Send + Sync {
    fn name(&self) -> &str;

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError>;
    async fn put(
        &self,
        key: &str,
        value: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<(), CacheError>;
    async fn evict(&self, key: &str) -> Result<bool, CacheError>;
    async fn clear(&self) -> Result<(), CacheError>;

    // object-safe default: no generics, no closures
    async fn contains(&self, key: &str) -> Result<bool, CacheError> {
        Ok(self.get(key).await?.is_some())
    }
}

#[async_trait]
pub trait CacheManager: Send + Sync {
    fn cache_names(&self) -> Vec<String>;
    /// Get or create `name`. Never fails: a provider may only fail on I/O,
    /// which the returned cache reports per operation.
    fn cache(&self, name: &str) -> Arc<dyn Cache>;

    /// Eagerly establish remote connections / pre-create `cache-names`.
    async fn warm_up(&self) -> Result<(), CacheError> { Ok(()) }
    /// Release connections. Called by the application on shutdown.
    async fn close(&self) {}
}
```

Both traits are object-safe (`Arc<dyn CacheManager + Send + Sync>` is the DI
key, `Arc<dyn Cache>` is what `cache()` returns). `async_trait` keeps them
usable from dyn contexts without `Box::pin` boilerplate.

### 2.1 Typed helpers (`CacheExt`)

```rust
#[async_trait]
pub trait CacheExt: Cache {
    async fn get_json<T: DeserializeOwned + Send>(&self, key: &str)
        -> Result<Option<T>, CacheError>;

    async fn put_json<T: Serialize + Sync>(&self, key: &str, value: &T, ttl: Option<Duration>)
        -> Result<(), CacheError>;

    /// Read-through: hit → deserialize; miss → `loader`, then store.
    /// Cache failures are logged (`rust_boot::cache`) and the loader still
    /// runs: caching is an optimization, never a correctness boundary.
    async fn get_or_load<T, F, Fut>(&self, key: &str, loader: F)
        -> Result<T, CacheError>
    where
        T: Serialize + DeserializeOwned + Send + Sync + 'static,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<T, CacheError>> + Send;
}

impl<C: Cache + ?Sized> CacheExt for C {}
```

`CacheExt` has generic methods on purpose: it is never used as a trait
object. The blanket impl makes it available on `dyn Cache` too
(`users.get_json::<User>("42")`).

Serialization is `serde_json` (already a workspace dependency). Values from
other languages stay readable; a JSON codec is the default, not a hard-coded
requirement at the boundary (raw `get`/`put` remain available).

### 2.2 Declarative macros (ADR-0029)

`rust-boot-macros` exports three body-rewrite attributes, re-exported by this
crate:

```rust
#[cacheable(cache = "users", key = id, manager = self.caches)]
#[cache_put(cache = "users", key = id, manager = self.caches)]
#[cache_evict(cache = "users", key = id, manager = self.caches)]
#[cache_evict(cache = "users", all_entries = true, manager = self.caches)]
```

| Option | Required | Meaning |
|---|---|---|
| `cache = "name"` | yes | cache namespace |
| `manager = <expr>` | yes | derefs to a `CacheManager` (`self.caches`, a parameter, `Inject<…>`) |
| `key = <expr>` | yes unless `all_entries` | `Display` expression evaluated **before** the body |
| `ttl_secs = <u64>` | no | per-entry TTL |
| `all_entries = true` | no (evict only) | `clear()` instead of evicting one key |

Semantics: `#[cacheable]` returns a hit without running the body and stores
`Ok` values; `#[cache_put]` always runs the body and stores `Ok`; `#[cache_evict]`
evicts after `Ok` (or after any return for non-`Result` methods). `Err` is
never cached, and cache failures are logged and ignored (fail-open).

Generated code calls only `::rust_boot_cache::__private::{get,put,evict,clear}`,
so the annotated crate needs no direct `serde`/`serde_json`/`tracing`
dependency. The annotated crate must depend on `rust-boot-cache` (the same
dependency contract `#[pre_authorize]` has with `rust-boot-security`).

Ordering contract: cache attributes go **above** `#[pre_authorize]` (the guard
then wraps the cached body), and stacked cache attributes run post-body steps
inner-first (`#[cache_evict]` above `#[cache_put]` leaves the fresh value).

## 3. Configuration

```rust
#[rust_boot_core::config(prefix = "cache", strict)]
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CacheConfig {
    /// `type` in YAML; `provider` is the Rust name. `simple` when absent.
    pub provider: CacheProvider,
    /// Eagerly created names; every other name is created on demand.
    pub cache_names: Vec<String>,
    /// TTL applied when a put passes `None` and the provider has none.
    pub default_ttl_secs: Option<u64>,
    pub simple: SimpleCacheConfig,
    pub moka: MokaCacheConfig,
    pub redis: RedisCacheConfig,
    pub valkey: ValkeyCacheConfig,
}
```

The `#[config]` macro already accepts snake_case and kebab-case keys, so
`cache-names` / `cache_names` both bind.

| Key | Default | Meaning |
|---|---|---|
| `cache.type` | `simple` | `simple \| moka \| redis \| valkey \| none` |
| `cache.cache-names` | `[]` | names created during `warm_up` |
| `cache.default-ttl-secs` | none | TTL for puts without one |
| `cache.simple.max-entries` | `10_000` | bound of the in-memory map |
| `cache.simple.ttl-secs` | none | default TTL |
| `cache.moka.max-capacity` | `10_000` | Moka entry capacity |
| `cache.moka.ttl-secs` | none | time-to-live |
| `cache.moka.tti-secs` | none | time-to-idle |
| `cache.redis.url` | `redis://127.0.0.1:6379` | connection URL |
| `cache.redis.username` | none | ACL user |
| `cache.redis.password` | none | `SecretString`, never logged |
| `cache.redis.prefix` | `rb` | key namespace |
| `cache.redis.ttl-secs` | none | default TTL |
| `cache.valkey.url` | `valkey://127.0.0.1:6379` | connection URL |
| `cache.valkey.prefix` | `rb` | key namespace |
| `cache.valkey.ttl-secs` | none | default TTL |

`CacheProvider` is a serde enum (`#[serde(rename_all = "kebab-case")]`), so
`cache.type: bogus` is a startup `ContextError::Config` naming the section
(ADR-0014 fail-fast).

`CacheConfig` carries `#[config]`, which registers it in
`CONFIG_COMPONENTS`: linking `rust-boot-cache` is enough for `Arc<CacheConfig>`
to be injectable, exactly like `ContextConfig` in core.

## 4. Manager and factories

```rust
pub trait CacheFactory: Send + Sync {
    fn create(&self, name: &str) -> Arc<dyn Cache>;
}

pub struct DefaultCacheManager {
    factory: Arc<dyn CacheFactory>,
    caches: RwLock<BTreeMap<String, Arc<dyn Cache>>>,
    names: Vec<String>,           // eagerly created (cache-names)
}

impl DefaultCacheManager {
    pub fn new(factory: Arc<dyn CacheFactory>, cache_names: Vec<String>) -> Self;
}

impl CacheManager for DefaultCacheManager {
    fn cache_names(&self) -> Vec<String>;      // eagerly created names
    fn cache(&self, name: &str) -> Arc<dyn Cache>; // RwLock get-or-insert
    async fn warm_up(&self) -> Result<(), CacheError>; // create cache-names
    async fn close(&self) {}
}
```

One manager implementation serves every provider; the provider is a
`CacheFactory`. This is the same split as `DataAccess` + backend marker:
the framework owns the vocabulary, the backend owns the driver.

`cache("users")` is `Arc<dyn Cache>` keyed by name; two calls return the same
instance (pointer equality is tested), so per-cache state (Moka's admission
policy, the simple map) is not duplicated.

## 5. Providers

### 5.1 Simple (default, no dependencies)

```rust
pub struct SimpleCache { name: String, inner: RwLock<SimpleInner>, default_ttl: Option<Duration> }
struct SimpleInner { map: HashMap<String, Entry>, max_entries: usize }
struct Entry { value: Vec<u8>, expires_at: Option<Instant> }
```

- `get`: expiry is checked lazily; an expired entry is removed and returns
  `None`. No background task, no timer, no dependency.
- `put`: overwrite; when `map.len() > max_entries`, expired entries are
  dropped first, then arbitrary (HashMap-order) keys until under the bound.
  **No LRU** — this is a functional default, not a performance cache; Moka is
  the answer when admission/eviction matters (documented on the type).
- `clear`: drops every entry of this cache (the map is per cache name).
- TTL precedence: `put(ttl)` > `default-ttl-secs` > `simple.ttl-secs`.

### 5.2 Moka (`feature = "moka"`)

```rust
pub struct MokaCache { name: String, inner: moka::future::Cache<String, Vec<u8>> }
```

- one `moka::future::Cache` per cache name, built by `MokaCacheFactory` from
  `max_capacity` + optional `time_to_live`/`time_to_idle`;
- per-put TTL uses `Cache::insert` with `Expiry`? v1 keeps the cache-level TTL
  and accepts `ttl` only when it equals the default; a per-entry expiry policy
  is a follow-up (Moka supports it via `Expiry`, but the trait's `Option<Duration>`
  would then need a custom policy per insert). Documented limitation.
- `clear`: `invalidate_all()`.

### 5.3 Redis (`feature = "redis"`)

```rust
pub struct RedisBackend {
    client: redis::Client,                       // sync construction
    connection: tokio::sync::OnceCell<redis::aio::ConnectionManager>, // lazy async
}
pub struct RedisCache { name: String, backend: Arc<RedisBackend>, prefix: String, default_ttl: Option<Duration> }
```

- `RedisBackend::new(cfg)` parses the URL / credentials into `redis::Client`
  synchronously; `connection()` does
  `get_or_try_init(|| client.get_connection_manager())`. A failed connect
  leaves the cell empty and is retried on the next call.
- `redis` features in Cargo: `tokio-comp`, `connection-manager` (rustls
  support is opt-in later; no TLS feature in v1).
- `get` → `GET`; `put` → `SET` (+ `PX` when a TTL applies); `evict` → `DEL`
  (returns `true` when 1); `clear` → `SCAN MATCH <prefix>:<name>:* COUNT 256`
  then `DEL` in batches. Never `FLUSHDB`.
- Key shape: `<prefix>:<cache-name>:<key>`.
- `warm_up` connects and `PING`s; `close` drops the connection manager.

### 5.4 Valkey (`feature = "valkey"`)

```rust
pub struct ValkeyBackend {
    config: valkey_glide::GlideClientConfiguration,
    client: tokio::sync::OnceCell<Arc<valkey_glide::GlideClient>>,
}
```

- `GlideClient::new(config, None).await` lives behind the same `OnceCell`
  lazy connect as Redis; the exact configuration builder is pinned against
  `valkey-glide 0.10` in `providers/valkey.rs` (the crate is young; the
  adapter is deliberately the only place that names its types).
- Commands: `GET`, `SET` with `PX`, `DEL`, `SCAN` + `DEL` for clear.
- `valkey-glide` declares MSRV 1.94.1; the feature is opt-in, and the
  workspace's declared MSRV is now 1.99 (ADR-0030, required by `secret-vault
  3.4.0`), so it is comfortably above this floor.

### 5.5 No-op (`cache.type = none`)

```rust
pub struct NoOpCacheManager;
impl CacheManager for NoOpCacheManager {
    fn cache_names(&self) -> Vec<String> { Vec::new() }
    fn cache(&self, name: &str) -> Arc<dyn Cache> { Arc::new(NoOpCache::new(name)) }
}
```

`get` is `None`, `put`/`evict`/`clear` succeed. Spring's `type=none` keeps the
`CacheManager` injectable; so does this.

## 6. Auto-configuration

`rust-boot-autoconfigure/src/cache.rs` (`feature = "cache"`):

```rust
#[::rust_boot_core::__private::linkme::distributed_slice(::rust_boot_core::AUTOCONFIGURE_MODULES)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static CACHE_MODULE: &AutoConfigureModuleDescriptor = &AutoConfigureModuleDescriptor::new(
    "rust-boot:autoconfigure:cache",
    &[condition::<dyn CacheManager + Send + Sync>()],  // provides
    &[],                                               // requires
    &[condition::<dyn CacheManager + Send + Sync>()],  // backs off
    &["cache"],
    150,                                               // before http-client (200)
    register_cache_manager,
);

fn register_cache_manager(builder: &mut ContextBuilder, config: &Config) -> Result<(), ContextError> {
    let cfg = config.extract_prefix::<CacheConfig>("cache")
        .map_err(|e| ContextError::Config { reason: e.to_string() })?;
    let manager: Arc<dyn CacheManager + Send + Sync> = match cfg.provider { /* … */ };
    builder.add_dyn(manager);
    Ok(())
}
```

Provider matching is feature-aware:

| `cache.type` | `cache-moka` off | `cache-moka` on |
|---|---|---|
| `moka` | `ContextError::Config` "requires feature cache-moka" | `MokaCacheFactory` |

Same for `redis` / `valkey`. `simple` and `none` are always available.

An application that registers its own manager wins:

```rust
let ctx = AppContext::builder()
    .register_dyn::<dyn CacheManager + Send + Sync>(Arc::new(MyCacheManager))
    .build()?;
```

The module sees the TypeId in the known set and backs off (ADR-0028
normative rule 2).

Umbrella features (`rust-boot-framework`):

```toml
cache = ["dep:rust-boot-cache", "rust-boot-autoconfigure/cache"]
cache-moka = ["cache", "rust-boot-autoconfigure/cache-moka"]
cache-redis = ["cache", "rust-boot-autoconfigure/cache-redis"]
cache-valkey = ["cache", "rust-boot-autoconfigure/cache-valkey"]
```

plus the hidden link anchor (`AUTOCONFIGURE_CACHE`) in `lib.rs`, the same
pattern as `http-client` (§2.4 of LLD-02): an unreferenced autoconfigure CGU
can be dropped by the linker.

## 7. Error model

```rust
#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("cache `{cache}`: {source}")]
    Backend { cache: String, #[source] source: Box<dyn std::error::Error + Send + Sync> },
    #[error("cache `{cache}`: serialization failed: {message}")]
    Serialization { cache: String, message: String },
    #[error("cache `{cache}`: configuration error: {message}")]
    Config { cache: String, message: String },
    #[error("cache `{cache}`: provider `{provider}` is not compiled in")]
    ProviderUnavailable { cache: String, provider: String },
}
```

`CacheError` is `Send + Sync` (the backend error is boxed) so it can cross
`.await` points and be stored in application error enums. Provider errors are
wrapped, never stringified at the source.

## 8. Testing

- **simple:** get/put/evict/clear, TTL expiry (short TTL + `tokio::time::sleep`),
  max-entries bound, manager identity (same name → same `Arc`), JSON round-trip
  and `get_or_load` fail-open (a cache whose `get` errors still runs the loader).
- **moka:** get/put/clear round-trip; capacity/TTL construction.
- **redis/valkey:** no live server in CI. Unit tests cover key namespacing and
  config parsing; an `#[ignore]`d integration test reads `REDIS_URL` /
  `VALKEY_URL` when a developer has a server.
- **autoconfigure:** default registers `dyn CacheManager`; app registration
  backs off; `cache.type = none` yields `NoOpCacheManager`;
  `cache.type = moka` without the feature is `ContextError::Config`.
- **umbrella:** `cargo check -p rust-boot-framework --features cache` and each
  provider feature in the CI matrix.

## 9. Spring mapping

| Spring | rust-boot | Status |
|---|---|---|
| `Cache` / `CacheManager` | same names, async, object-safe | shipped |
| `spring-boot-starter-cache` | umbrella feature `cache` | shipped |
| `spring.cache.type` | `cache.type` + provider features | shipped |
| `spring.cache.cache-names` | `cache.cache-names` | shipped |
| `@ConditionalOnMissingBean(CacheManager)` | autoconfigure back-off | shipped |
| `@Cacheable` / `@CachePut` / `@CacheEvict` | `#[cacheable]` / `#[cache_put]` / `#[cache_evict]` body macros (explicit `manager = …`) | shipped v1 (ADR-0029); `#[caching]` container deferred |
| `CacheManagerCustomizer` | register your own `dyn CacheManager` | covered by back-off |
| `/actuator/caches` | — | follow-up |
| `Caffeine` provider | `moka` provider (the Rust Caffeine analogue) | shipped |
| `Redis` provider | `redis` provider | shipped |
| `spring.cache.redis.key-prefix` | `cache.redis.prefix` | shipped |

## 10. Follow-ups

1. `#[caching]` container and `condition`/`unless` predicates (ADR-0029 §5).
2. Default `manager` via a `CacheAccess` trait or an ambient scope.
3. Per-entry TTL for Moka (`Expiry` policy).
4. TLS for Redis (rustls feature) and clustered Redis/Valkey.
5. Cache metrics (hit/miss/eviction) and an actuator `/caches` endpoint.
6. A `CacheHealthIndicator` for remote providers (ping-based readiness).
