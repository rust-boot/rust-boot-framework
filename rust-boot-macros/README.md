# rust-boot-macros

[![crates.io](https://img.shields.io/crates/v/rust-boot-macros.svg)](https://crates.io/crates/rust-boot-macros)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-macros)](https://docs.rs/rust-boot-macros)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

Proc macros for the [rust-boot](https://github.com/rust-boot/rust-boot-framework#readme)
framework.

## Macros

| Macro | Purpose |
|---|---|
| `#[component]` / `#[component(lifecycle)]` | Register an inherent `impl` block's type as a singleton component, with constructor injection and optional `Lifecycle` hooks. |
| `#[config(prefix = "...", strict)]` | Bind a `serde::Deserialize` struct from configuration into `Arc<T>`. |
| `#[controller("/path")]` | Turn an inherent impl block of route handlers into a registered axum router. |
| `#[pre_authorize("...")]` | Compile-time route guard for `isAuthenticated()` / `hasAnyRole(...)` (re-exported via `rust-boot-security`). |
| `#[rust_boot_framework::main]` | Application entry point: builds the tokio runtime and runs rust-boot bootstrap, returning `ExitCode`. |
| `#[cacheable]`, `#[cache_put]`, `#[cache_evict]` | Declarative caching over an explicit `CacheManager` expression (re-exported via `rust-boot-cache`, ADR-0029). |

Generated code only needs a dependency on `rust-boot-core` (or the `rust-boot-framework`
umbrella): internal `linkme` paths are redirected through
`::rust_boot_core::__private::linkme`, so downstream crates do not need a direct
`linkme` dependency.

## Features

| Feature | What it enables |
|---|---|
| `experimental-transactional` | Gates the experimental `#[transactional]` body-rewrite macro (ADR-0018). It exists as a flag but gates no shipped code yet — deferred to 6b. |

## Install

```toml
[dependencies]
rust-boot-macros = "0.4"
```

In normal use you do not depend on this crate directly: `rust-boot-core` and
`rust-boot-web` re-export the macros, and `rust-boot-framework` pulls them in through
its prelude.

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-macros)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-core](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/01-rust-boot-core.md)
- [Low-level design: rust-boot-web](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/03-rust-boot-web.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
