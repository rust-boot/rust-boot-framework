# rust-boot-security

[![crates.io](https://img.shields.io/crates/v/rust-boot-security.svg)](https://crates.io/crates/rust-boot-security)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-security)](https://docs.rs/rust-boot-security)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

Authentication primitives and bearer extraction for the
[rust-boot](https://github.com/rust-boot/rust-boot-framework#readme) framework.

## What it provides

- **Authentication** (`Authenticator` → `Principal`) — an `Authenticator` verifies a
  credential and maps its claims into a `Principal` (subject, roles, authorities,
  optional claims). The framework ships `JwtAuthenticator` behind the `jwt` feature
  (single key source: `jwks-url`, `public-key`, or `secret`; algorithm allow-list;
  `none` rejected; `exp`/`nbf`/`iss`/`aud` checks). `middleware::require_authenticated`
  runs it once per request and stores the principal in request extensions; `Principal`
  and `RequireAnyRole` recover it in handlers. Authentication failure is **401**; an
  authenticated principal lacking a role is **403**.
- **Request-local principal** — `with_principal`, `current_principal`, and
  `require_principal` scope the principal for `#[pre_authorize("...")]` guards and
  services without a `&Principal` parameter. Deliberately separate from
  `RequestContext`/`SecurityContext`, which propagate outbound.
- **Bearer extraction** — `Bearer` (a `SecretString`-backed credential, `!Clone`,
  `!PartialEq`), `RequireAuth` (presence guard, 401 otherwise), and `CurrentUser`
  (bearer extractor). These are credentials, not authenticated principals.
- **Browser sessions and CSRF** (feature `session`, ADR-0022) — an opaque 244-bit
  `HttpOnly` session cookie rotated on login, a pluggable `SessionStore` (in-memory
  implementation shipped), `SessionManager` / `SessionAuthenticator`, and
  `CsrfGuard` + `require_csrf` (constant-time double-submit check for cookie-authenticated
  unsafe methods).
- **Structured audit events** (ADR-0024) — `AuditEvent` emitted to the
  `rust_boot::security::audit` target with no credential material by construction.

## Features

| Feature | What it enables |
|---|---|
| `jwt` | `JwtAuthenticator`, `JwtConfig`, `Principal` claims verification (`jsonwebtoken`). |
| `jwt-jwks` | HTTP JWKS fetching via `HttpJwksSource` on top of `jwt`. |
| `session` | Session cookie authentication and CSRF protection (ADR-0022). |

## Install

```toml
[dependencies]
rust-boot-security = { version = "0.4", features = ["jwt", "session"] }
```

Or through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["security-jwt", "security-jwt-jwks", "security-session"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-security)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [Low-level design: rust-boot-security](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/09-rust-boot-security.md)
- [Architecture Decision Records](https://github.com/rust-boot/rust-boot-framework/tree/main/docs/decisions)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
