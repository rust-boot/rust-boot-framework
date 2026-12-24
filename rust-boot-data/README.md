# rust-boot-data

[![crates.io](https://img.shields.io/crates/v/rust-boot-data.svg)](https://crates.io/crates/rust-boot-data)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-data)](https://docs.rs/rust-boot-data)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

The narrow data-access boundary and shared transaction guard for the
[rust-boot](https://github.com/rust-boot/rust-boot-framework#readme) framework.

## What it provides

- **`DataAccess`** — abstracts pool acquisition and transactions only. Query building,
  entity mapping, and query derivation stay inside each integration crate (ADR-0004).
- **`TxState<D>`** — the single transaction guard shape every integration hands out: an
  owned native transaction (`Tx = ...`), an `Active → Committed | RolledBack` state
  machine, `&mut` executor threading, and RAII rollback delegated to the native
  transaction's `Drop` (ADR-0010, ADR-0015). The guard never awaits in `Drop`.
- **`CrudRepo`** — the ORM-agnostic repository seam.
- **`Migrator` + `DataConfig`** — startup migrations behind the `data.migrate_on_start`
  setting.

`#[transactional]` body rewriting is experimental and not shipped; `TxState` is the
supported transaction API.

## Install

```toml
[dependencies]
rust-boot-data = "0.4"
```

Bring an integration crate for the actual backend (`rust-boot-data-seaorm` or
`rust-boot-data-sqlx`). The umbrella crate exposes the boundary through its default
`data` feature.

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-data)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-data](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/04-rust-boot-data.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
