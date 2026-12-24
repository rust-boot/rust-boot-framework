# rust-boot-core

[![crates.io](https://img.shields.io/crates/v/rust-boot-core.svg)](https://crates.io/crates/rust-boot-core)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-core)](https://docs.rs/rust-boot-core)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

Application context, compile-time component registry, lifecycle, and request-context
propagation — the foundation of the [rust-boot](https://github.com/rust-boot/rust-boot-framework#readme)
framework.

## What it provides

- **Component registry** — `#[component]` registers constructors into the `linkme`
  `COMPONENTS` slice. `AppContext::build` validates missing, duplicate, and cyclic
  dependencies at startup, then constructs components in deterministic topological order.
  Resolution is `TypeId`-based; `ContextBuilder::register_dyn` / `AppContext::get_dyn`
  cover trait objects.
- **Externalized configuration** — `Config` merges `application.{toml,yml}`, profile
  overrides, environment variables (`RUST_BOOT_`), and CLI flags via `figment`.
  `#[config(prefix = "...")]` binds structs into `Arc<T>`.
- **Lifecycle and bootstrap** — `Lifecycle` hooks run in dependency order on startup and
  reverse order on shutdown, with rollback on failure. `run` / `run_with` are the entry
  points behind `#[rust_boot_framework::main]`.
- **Request context** — `RequestContext`, `SecurityContext`, task-local scoping
  (`with_context`, `current_context`), child-task propagation (`BootTask`), and the
  protocol-independent `ContextPropagator` / `ContextCarrier` contracts with
  `DefaultPropagator`.
- **Health and auto-configuration** — `HEALTH_INDICATORS` / `aggregate_health` and the
  `AUTOCONFIGURE_MODULES` descriptor slice.

## Install

```toml
[dependencies]
rust-boot-core = "0.4"
```

Most applications depend on the umbrella crate instead, which re-exports this crate
through its prelude:

```toml
[dependencies]
rust-boot-framework = "0.4"
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-core)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-core](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/01-rust-boot-core.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
