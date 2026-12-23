# 0029. Declarative cache macros (`#[cacheable]`, `#[cache_put]`, `#[cache_evict]`)

- **Status:** accepted
- **Date:** 2026-12-23
- **Builds on:** ADR-0028 (cache abstraction; §6 deferred these macros to their own ADR), ADR-0020 (body-rewrite precedent: `#[pre_authorize]`), ADR-0019 (trait-object DI), ADR-0003 (constructor injection), ADR-0008 (`TypeId`-only DI).
- **Implements:** the `@Cacheable`/`@CachePut`/`@CacheEvict` slice of [issue #6](https://github.com/rust-boot/rust-boot-framework/issues/6).

## Context

ADR-0028 shipped the programmatic cache seam (`Cache`, `CacheManager`,
`CacheExt`) and deliberately deferred the annotation layer: rust-boot has no
runtime proxies (HLD-01 N1/N2), so a Spring-style annotation must be a
**body-rewrite attribute macro**, the same mechanism `#[pre_authorize]`
already uses successfully.

The hard question is not the rewrite, it is *where the `CacheManager` comes
from*. `#[pre_authorize]` reads a task-local `Principal` scoped by the
authentication middleware. There is no cache task-local, and inventing one
means either a web middleware inside `rust-boot-cache` (an axum dependency it
should not have) or requiring every application to install its own scope.
Meanwhile the manager is already a DI singleton in the application context:
environments where the annotated method runs (HTTP handler, background job,
test) all have a way to reach it explicitly.

## Decision

### 1. Three body-rewrite macros, one parser

`rust-boot-macros` gains `#[cacheable]`, `#[cache_put]`, `#[cache_evict]`,
re-exported by `rust-boot-cache` (and by the umbrella under the `cache`
feature). They work on `async fn` with a body, typically methods inside a
`#[component] impl`:

```rust
#[cacheable(cache = "users", key = id, manager = self.caches)]
async fn find(&self, id: u64) -> Result<User, AppError> { /* ... */ }
```

- `cache = "name"` — literal cache name (the namespace).
- `key = <expr>` — a Rust expression evaluated in method scope, converted
  with `Display`. Any expression works: `id`, `isbn.raw_number`,
  `format!("book:{}", isbn)`, `some_type::hash(&isbn)`.
- `manager = <expr>` — an expression that derefs to a `CacheManager`
  (`self.caches`, a `caches` parameter, an `Inject<dyn CacheManager>`).
- `ttl_secs = 60` — optional per-entry TTL.
- `all_entries = true` (evict only) — clear the cache instead of evicting
  one key; `key` becomes optional.

### 2. The manager is explicit, not ambient

v1 requires `manager`. No task-local, no global registry, no AOP:

- it works in every execution environment, not just web requests;
- there is no hidden state to leak between requests or tests;
- it matches ADR-0003 (constructor injection) instead of importing Spring's
  proxy model, which HLD-01 N1/N2 already rejected.

A future `#[cacheable]` default via a `CacheAccess` trait on `self` (or an
ambient scope installed by middleware) is compatible with this design and can
be added without changing key semantics.

### 3. Semantics

| Macro | Pre | Post (on `Ok`) |
|---|---|---|
| `#[cacheable]` | hit → return cached value; corrupt entry → evict + miss | store value |
| `#[cache_put]` | key evaluated before the body | store value |
| `#[cache_evict]` | key evaluated before the body | evict key, or `clear()` with `all_entries` |

- `#[cacheable]`/`#[cache_put]` require `async fn … -> Result<T, E>`; `T` must
  be `Serialize + DeserializeOwned`. `Err` values are never cached.
- `#[cache_evict]` accepts any return type: for `Result` it evicts on `Ok`,
  otherwise after the body returns (Spring's `beforeInvocation = false`).
- The key is always evaluated **before** the body, so it can borrow arguments
  the body consumes.
- **Fail-open:** cache read/write/evict errors are logged at
  `rust_boot::cache` and never change the method's result. The generated code
  only names `::rust_boot_cache`, so the annotated crate needs no direct
  `serde`, `serde_json`, or `tracing` dependency.

### 4. Attribute ordering is part of the contract

Attribute macros expand outside-in, so:

- `#[cacheable]` **above** `#[pre_authorize]` is required: the authorization
  guard then expands last and wraps the cached body, so a cache hit can never
  bypass authorization. The reverse order is a security bug.
- Stacked cache attributes run their post-body steps inner-first. For a method
  that both invalidates and refreshes, list the invalidation first:
  `#[cache_evict(...)]` then `#[cache_put(...)]` leaves the fresh value in place.

Both rules are documented on the macros and pinned by tests.

### 5. Limits (documented, not silent)

- Early `return` inside the body bypasses the post-body store/evict (the macro
  wraps the block; it does not rewrite `return` statements). Use the tail
  expression.
- No single-flight/stampede protection (Moka's native protection is not
  reachable through the erased trait).
- No `condition`/`unless`, no `#[caching]` container, no sync functions, no
  trait declarations without a body. `@Caching` is covered by stacking
  attributes.

## Alternatives considered

- **Ambient task-local (`with_cache_manager`)** exactly mirroring
  `#[pre_authorize]`. Rejected for v1: something must install the scope
  (web middleware → axum dependency in the cache crate, or app boilerplate),
  and it silently does nothing in a background task that forgot the scope.
- **Default `self.cache_manager()` via a `CacheAccess` trait.** Viable and
  compatible; deferred so v1 has one obvious way to name the manager.
- **Auto-generated key from all parameters.** Rejected: `Debug` output is not
  a stable key, and it can accidentally include credentials or volatile
  fields. Spring's `SimpleKey` has the same caveat; explicit keys are safer.
- **`#[caching(...)]` container now.** Rejected: stacking already expresses
  it, and the container's nested attribute syntax is a larger parser for no
  new capability.
- **Supporting sync functions** via `block_on`. Rejected: it can deadlock a
  current-thread runtime, and the cache trait is async.

## Consequences

**Easier:** one annotation replaces the get/serialize/put boilerplate; the
same service code works with every provider; cache failures cannot break a
request.

**Harder / trade-offs:** every annotation names its manager; early returns
need discipline; stacking order matters and must be documented; a cache hit
still runs the method's key expression.

**Normative rules (do not regress):**
1. A cache hit must never skip an authorization guard: cache attributes go
   above `#[pre_authorize]`.
2. Cache errors never change the annotated method's result.
3. `Err` values are never cached.
4. Generated code references only `::rust_boot_cache` (no transitive serde or
   tracing dependencies on the application).
5. Keys are explicit expressions; never auto-derived from parameter `Debug`.

## Related

- ADR-0028: cache boundary and providers.
- ADR-0020: `#[pre_authorize]` body-rewrite precedent and task-local principal.
- LLD-10 `docs/lld/10-rust-boot-cache.md` §2.2, HLD-03 §5.4.
- Spring caching annotations: <https://docs.spring.io/spring-framework/reference/integration/cache/annotations.html>.
