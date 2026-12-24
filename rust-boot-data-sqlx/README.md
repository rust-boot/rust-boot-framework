# rust-boot-data-sqlx

[![crates.io](https://img.shields.io/crates/v/rust-boot-data-sqlx.svg)](https://crates.io/crates/rust-boot-data-sqlx)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-data-sqlx)](https://docs.rs/rust-boot-data-sqlx)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

sqlx integration over the owned-`Tx` data boundary for the
[rust-boot](https://github.com/rust-boot/rust-boot-framework#readme) framework
(ADR-0017 starter parity).

## What it provides

- **`Sqlx<DB>`** — implements `rust_boot_data::DataAccess` generically over any
  `sqlx::Database`, with `Tx = sqlx::Transaction<'static, DB>`: an owned transaction
  that keeps its checked-out connection until commit/rollback/drop, handed to the shared
  `TxState` guard (ADR-0010).

Raw and typed SQL repositories are user-written on top of `tx.executor()`; sqlx's
`query!` macros stay behind sqlx rather than a rust-boot abstraction.

## Install

```toml
[dependencies]
rust-boot-data-sqlx = "0.4"
```

The umbrella crate also keeps a `data-sqlx` compatibility feature, but adapters are
selected explicitly as standalone crates.

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-data-sqlx)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-data](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/04-rust-boot-data.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
