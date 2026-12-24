# rust-boot-actuator

[![crates.io](https://img.shields.io/crates/v/rust-boot-actuator.svg)](https://crates.io/crates/rust-boot-actuator)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-actuator)](https://docs.rs/rust-boot-actuator)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

Operational endpoints over core's `HEALTH_INDICATORS` / `COMPONENTS` slices,
`AppContext::config()`, and `rust-boot-observability`'s Prometheus metrics handle.

## Endpoints

Mount the router explicitly in your application:

```rust
let app = build_root_router(Arc::clone(&ctx))?
    .nest("/actuator", rust_boot_actuator::router(ctx));
```

| Endpoint | Behavior |
|---|---|
| `GET /health[?group=liveness\|readiness]` | Aggregate over registered indicators; `503` when `Down`/`OutOfService`, `200` otherwise, `UNKNOWN` with no indicators. |
| `GET /info` | The app's `AppInfo` component, `{}` when absent. |
| `GET /metrics` | Prometheus text (`text/plain; version=0.0.4`); `503` when no recorder is installed. |
| `GET /env` | Merged config as JSON with secret-shaped keys redacted (ADR-0013). |
| `GET /components` | Descriptor slices, sorted and deterministic. |

Note the endpoint is **`/components`, not `/beans`**: it reflects rust-boot's
`#[component]` / `ComponentDescriptor` vocabulary and reads descriptor metadata rather
than downcasting component instances.

## Install

```toml
[dependencies]
rust-boot-actuator = "0.4"
```

Or through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["actuator"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-actuator)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-actuator](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/05-rust-boot-actuator.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
