# rust-boot-autoconfigure

[![crates.io](https://img.shields.io/crates/v/rust-boot-autoconfigure.svg)](https://crates.io/crates/rust-boot-autoconfigure)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-autoconfigure)](https://docs.rs/rust-boot-autoconfigure)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

Compile-time auto-configuration: conditional/feature wiring and starter definitions for the
[rust-boot](https://github.com/rust-boot/rust-boot-framework#readme) framework.

## What it does

Autoconfigure modules register sync-constructible defaults unless the app already supplies
its own (`@ConditionalOnMissingBean` analogue via `AutoConfigureModuleDescriptor`, using
`TypeId`-based conditions and `&Config`). Modules are emitted into `AUTOCONFIGURE_MODULES`
and evaluated during `AppContext::build` before graph validation.

Deliberately **not** handled here:

- datasource/pool defaults — pool creation is async while `AppContext::build()` is sync;
  register pools with `ContextBuilder::register` in `main()`;
- `rust_boot_observability::init()` — the application calls it at its entry point rather
  than having a linked crate install a process-global subscriber.

## Features

| Feature | What it enables |
|---|---|
| `http-client` | Default `BootHttpClient` module (`HttpConfig`, policy from `context:` config). |
| `cache` | Lazy cache manager module (back-off on an app-registered `dyn CacheManager`). |
| `cache-moka` | Moka cache provider behind `cache`. |
| `cache-redis` | Redis cache provider behind `cache`. |
| `cache-valkey` | Valkey cache provider behind `cache`. |
| `secrets` | Lazy `SecretVaultManager` module, order 50. |
| `secrets-aws` | AWS Secrets Manager provider behind `secrets`. |
| `secrets-gcp` | GCP Secret Manager provider behind `secrets`. |
| `secrets-azure` | Azure Key Vault provider behind `secrets`. |
| `secrets-vault` | HashiCorp Vault provider behind `secrets`. |
| `secrets-memory-encryption` | RustCrypto AEAD in-memory encryption behind `secrets`. |
| `data`, `data-seaorm`, `data-sqlx`, `data-diesel` | Retained compatibility aliases for umbrella wiring; adapter crates are selected explicitly. |

## Install

```toml
[dependencies]
rust-boot-autoconfigure = "0.4"
```

Usually enabled through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["web", "cache"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-autoconfigure)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: autoconfigure](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/02-rust-boot-autoconfigure.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
