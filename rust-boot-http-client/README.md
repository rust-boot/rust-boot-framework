# rust-boot-http-client

[![crates.io](https://img.shields.io/crates/v/rust-boot-http-client.svg)](https://crates.io/crates/rust-boot-http-client)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-http-client)](https://docs.rs/rust-boot-http-client)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

Outbound HTTP client with policy-driven context propagation (a `reqwest` wrapper) for the
[rust-boot](https://github.com/rust-boot/rust-boot-framework#readme) framework.

## What it provides

`BootHttpClient` wraps `reqwest` so application code reads plainly —
`client.get(url).send().await?` — without manual header plumbing. Before executing, it
takes the `RequestContext` (explicit `send_with` or ambient `current_context`) and injects
through the same `DefaultPropagator` the web layer uses inbound:

- correlation id per the configured source;
- W3C `traceparent` (bridged from the active OpenTelemetry span when
  `rust-boot-observability` is initialized, or from `RequestContext` trace fields
  otherwise);
- whitelisted context attributes.

`Authorization` follows a secure-by-default gate: it is propagated **only** when
`authorization.enabled` is set **and** the exact target host is allow-listed (or a
`TokenExchanger` scopes it). Cookies are never propagated. Idempotent transport retries
are opt-in.

`HeaderMapCarrier` for the outbound header map lives here so `rust-boot-core` stays
HTTP-independent. HTTP 4xx/5xx responses are `Ok(Response)` by design; call
`error_for_status()` or map the status at the application edge.

## Install

```toml
[dependencies]
rust-boot-http-client = "0.4"
```

Or through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["http-client"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-http-client)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-http-client](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/07-rust-boot-http-client.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
