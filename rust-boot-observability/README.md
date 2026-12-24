# rust-boot-observability

[![crates.io](https://img.shields.io/crates/v/rust-boot-observability.svg)](https://crates.io/crates/rust-boot-observability)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-observability)](https://docs.rs/rust-boot-observability)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

Tracing/logging/OpenTelemetry integration and correlation-id attachment for the
[rust-boot](https://github.com/rust-boot/rust-boot-framework#readme) framework.

## What it provides

`init()` installs the process subscriber stack once:

- **fmt layer** — `tracing-subscriber` with an `EnvFilter` (default `info`,
  overridable via `observability.log_filter` / `RUST_LOG`), text/pattern formatting
  (`observability.log_pattern`), or JSON logs (`observability.json_logs`).
- **OTel layer** — `tracing-opentelemetry` over an SDK `TracerProvider`. OTLP/HTTP
  export is attached **only** when `observability.otlp_endpoint` is set (via `reqwest`,
  no gRPC dependency); the provider is always installed so local spans carry
  authoritative W3C trace ids.
- **metrics recorder** — `metrics-exporter-prometheus` (install-once); scrape text is
  exposed via `prometheus_scrape()` and served over HTTP by `rust-boot-actuator`'s
  `/metrics` endpoint.

`request_span` and `current_trace_ids` bridge the active OpenTelemetry span into
`RequestContext`, so logs, contexts, and outbound HTTP/messaging calls share one trace.
Redaction helpers (`serialize_secret_redacted`, `serialize_opt_secret_redacted`) keep
secrets out of serialized output.

## Install

```toml
[dependencies]
rust-boot-observability = "0.4"
```

Or through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["observability"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-observability)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-observability](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/08-rust-boot-observability.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
