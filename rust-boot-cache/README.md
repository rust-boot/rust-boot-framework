# rust-boot-cache

[![crates.io](https://img.shields.io/crates/v/rust-boot-cache.svg)](https://crates.io/crates/rust-boot-cache)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-cache)](https://docs.rs/rust-boot-cache)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

The caching boundary for the [rust-boot](https://github.com/rust-boot/rust-boot-framework#readme)
framework: `Cache`, `CacheManager`, serde helpers (`CacheExt`), and pluggable providers
(ADR-0028).

## Providers

| `cache.type` | Cargo feature | Backend |
|---|---|---|
| `simple` (default) | built in | bounded in-memory map, lazy TTL |
| `moka` | `moka` | `moka::future::Cache` |
| `redis` | `redis` | `redis` crate (`ConnectionManager`) |
| `valkey` | `valkey` | `valkey-glide` |
| `none` | built in | `NoOpCacheManager` |

## Use

```rust
let caches = ctx.get_dyn::<dyn CacheManager + Send + Sync>().expect("cache starter");
let users = caches.cache("users");

let user: User = users
    .get_or_load("42", || async { repo.find(42).await })
    .await?; // cache errors fall through to the loader
```

Keys are namespaced `<prefix>:<cache>:<key>` and `clear()` is namespace-scoped
(`SCAN` + `DEL`, never `FLUSHDB`). Configuration lives under `cache.*`;
`cache.type` selects the provider at runtime and the Cargo feature decides what is
compiled in.

Declarative macros `#[cacheable]`, `#[cache_put]`, and `#[cache_evict]` (ADR-0029) take
an explicit `manager = …` expression, a `key` expression, `ttl_secs`, and `all_entries`.

## Features

| Feature | What it enables |
|---|---|
| `simple` (default) | The dependency-free in-memory provider. |
| `moka` | High-performance in-memory provider backed by Moka. |
| `redis` | Redis provider backed by the `redis` crate. |
| `valkey` | Valkey provider backed by the official `valkey-glide` client. |

## Install

```toml
[dependencies]
rust-boot-cache = { version = "0.4", features = ["moka"] }
```

Or through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["cache", "cache-moka"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-cache)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-cache](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/10-rust-boot-cache.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
