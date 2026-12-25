# rust-boot-test

[![crates.io](https://img.shields.io/crates/v/rust-boot-test.svg)](https://crates.io/crates/rust-boot-test)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-test)](https://docs.rs/rust-boot-test)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

The partial-context test harness for the
[rust-boot](https://github.com/rust-boot/rust-boot-framework#readme) framework.

## What it provides

- **Isolated config and mock substitution** — deterministic config isolation
  (`isolated_config`, `TestApp`) plus `mockall` seams substituted with
  `TestApp::replace` / `TestApp::replace_dyn` (the `@MockBean` analogue: the supplied
  instance wins regardless of what the graph would otherwise have built).
- **Compile-time graph slicing (`web` feature)** — `TestApp::web_slice` and
  `TestApp::web_slice_to` prune the graph to exactly the components the selected
  controller subtree needs. Unreachable `#[component]`s are not constructed and their
  `Lifecycle::start` never runs, while a missing collaborator on a reachable controller
  still fails cleanly at build time.
- **In-process HTTP client (`web` feature)** — `TestServer` drives the real layered
  router in-process (no sockets, no sleeps) with helpers for bearer/cookie/CSRF headers,
  JSON bodies, correlation ids, and RFC 7807 assertions (`is_problem()`).

```rust
// @WebMvcTest(OrderController) in rust-boot form
let server = TestApp::new()
    .toml("[context.propagation]\nheaders = [\"x-tenant-id\"]")
    .replace_dyn::<dyn Repo + Send + Sync>(Arc::new(MockRepo::new()))
    .web_slice_to(&["OrderController"])?
    .serve()?;
let resp = server.get("/orders/7").send().await;
assert_eq!(resp.status_code(), 200);
```

## Features

| Feature | What it enables |
|---|---|
| `web` | `rust-boot-web` integration: `TestServer`, `TestRequest`, `TestResponse`, and `web_slice*`. Without it, only the config and graph harness are available. |

## Install

```toml
[dev-dependencies]
rust-boot-test = { version = "0.4", features = ["web"] }
```

Or through the umbrella crate:

```toml
[dev-dependencies]
rust-boot-framework = { version = "0.4", features = ["test-web"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-test)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [High-level design: web, data, cross-cutting (test harness, §6.1)](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/hld/03-web-data-cross-cutting.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
