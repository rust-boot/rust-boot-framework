# rust-boot-data-diesel

Diesel integration for the [rust-boot](https://github.com/rust-boot/rust-boot-framework#readme)
framework, intended to implement `rust-boot-data`'s `DataAccess` boundary via
`diesel-async` (ADR-0017).

**Scaffold only — not published (`publish = false`).** The crate is a placeholder
reserved for the Diesel starter, which was re-sequenced per ADR-0017. Use
[`rust-boot-data-seaorm`](https://crates.io/crates/rust-boot-data-seaorm) (default) or
[`rust-boot-data-sqlx`](https://crates.io/crates/rust-boot-data-sqlx) today.

Design: [LLD-04 — rust-boot-data](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/04-rust-boot-data.md).

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
