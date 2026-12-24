# rust-boot-messaging

[![crates.io](https://img.shields.io/crates/v/rust-boot-messaging.svg)](https://crates.io/crates/rust-boot-messaging)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-messaging)](https://docs.rs/rust-boot-messaging)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

The `ContextCarrier` binding for message headers, plus a dummy in-process transport for the
[rust-boot](https://github.com/rust-boot/rust-boot-framework#readme) framework.

## What it provides

**v1 boundary:** there is **no broker here** (no Kafka, AMQP, or Redis). This crate ships
the broker-independent contract:

- `MessageHeaders` — the canonical-case header carrier implementing `ContextCarrier`.
- `MessageEnvelope`, `MessageHandler`, `MessageError`.
- `publish_headers` / `publish_from_current` and `consume_context` — propagation helpers.
- `LoopbackBus` — a dummy transport for in-process testing that delivers inline, in
  subscription order, restoring the captured context around each handler.

### Security propagation rule

Events propagate **correlation id, W3C trace context, and explicitly whitelisted
attributes** — and **never** the incoming `Authorization` credential. The rule is enforced
structurally on both edges: `publish_headers` takes no credential argument and strips the
credential header whatever the policy whitelists; `consume_context` extracts through a
no-credential carrier view, so a forged message cannot mint a `SecurityContext`.

## Install

```toml
[dependencies]
rust-boot-messaging = "0.4"
```

Or through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["messaging"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-messaging)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [High-level design: context propagation](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/hld/04-context-propagation.md)
- [Low-level design: rust-boot-observability (messaging carrier note)](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/08-rust-boot-observability.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
