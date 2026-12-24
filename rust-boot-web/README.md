# rust-boot-web

[![crates.io](https://img.shields.io/crates/v/rust-boot-web.svg)](https://crates.io/crates/rust-boot-web)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-web)](https://docs.rs/rust-boot-web)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

The HTTP server layer of the [rust-boot](https://github.com/rust-boot/rust-boot-framework#readme)
framework, built on `axum` and `tower`.

## What it provides

- **Controllers and routing** — `#[controller]` registers routes into the `CONTROLLERS`
  `linkme` slice; `build_root_router` (or `build_root_router_selecting` for sliced tests)
  assembles them.
- **Dependency injection and validation** — `Inject<T>` resolves concrete components and
  `dyn Trait + Send + Sync` objects from `AppState` (validated at startup by
  `validate_controllers`). `Validated<T>` validates JSON payloads with `validator` and
  returns structured `400` errors.
- **Error normalization** — `AppError` and `ProblemLayer` render errors (including axum
  extractor rejections and the 404 fallback) as RFC 7807 `application/problem+json`
  (`ProblemDetail`).
- **Request context and observability** — `ContextLayer` extracts inbound correlation and
  trace headers into `RequestContext`. The `otel` feature attaches request spans and
  trace-id bridging through `rust-boot-observability`.
- **Hardening** — security headers, CORS, request timeout, and body limits with
  secure-by-default settings (`harden_router`, `CorsConfig`).

## Features

| Feature | What it enables |
|---|---|
| `otel` | OpenTelemetry request spans and trace-id bridging via `rust-boot-observability`. |

## Install

```toml
[dependencies]
rust-boot-web = "0.4"
```

Or through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["web"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-web)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-web](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/03-rust-boot-web.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
