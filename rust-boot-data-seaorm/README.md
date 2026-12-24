# rust-boot-data-seaorm

[![crates.io](https://img.shields.io/crates/v/rust-boot-data-seaorm.svg)](https://crates.io/crates/rust-boot-data-seaorm)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-data-seaorm)](https://docs.rs/rust-boot-data-seaorm)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

SeaORM integration for the [rust-boot](https://github.com/rust-boot/rust-boot-framework#readme)
framework — the default data stack (ADR-0004, ADR-0017).

## What it provides

- **`SeaOrm`** — implements `rust_boot_data::DataAccess` over SeaORM's owned, `'static`
  `DatabaseTransaction` (ADR-0010).
- **`SeaTx`** — the shared `TxState` guard specialized for SeaORM.
- **`SeaCrudRepo<E>`** — generic CRUD repository over the ORM-agnostic `CrudRepo` seam.
- **`SeaMigrator<M>`** — bridges `sea-orm-migration`'s `MigratorTrait` to rust-boot's
  `Migrator` trait, so startup migrations run behind `data.migrate_on_start`.

Query-derivation macros (`#[sea_repository]`, `#[finders]`) are planned for a future
release; use `SeaCrudRepo` or SeaORM queries directly over `SeaTx::executor()`.

## Install

```toml
[dependencies]
rust-boot-data-seaorm = "0.4"
```

The umbrella crate also keeps a `data-seaorm` compatibility feature, but adapters are
selected explicitly as standalone crates.

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-data-seaorm)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-data](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/04-rust-boot-data.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
