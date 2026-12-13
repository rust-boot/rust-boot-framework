//! `rust-boot-http-client` — outbound HTTP with policy-driven context
//! propagation (ADR-0006 §3/§6, ADR-0012).
//!
//! [`BootHttpClient`] wraps `reqwest` so application code reads plainly —
//! `client.get(url).send().await?` (or [`send`](BootHttpClient::send)) —
//! with no manual header plumbing. Before executing it takes the
//! `RequestContext` (explicit `send_with` or ambient `current_context`), and
//! injects through the same core [`rust_boot_core::DefaultPropagator`] the web layer uses
//! inbound — correlation id per the configured source, W3C `traceparent`
//! (v0.1: from `RequestContext` trace fields; the OTel-span source arrives
//! with Increment 8), and the whitelist's attributes. `Authorization`
//! follows the secure-by-default gate: **nothing** unless
//! `authorization.enabled` **and** the target host is allow-listed (ADR-0006
//! §4); cookies are never propagated (hard rule, ADR-0012).
//!
//! The outbound `HeaderMap` binding ([`HeaderMapCarrier`]) lives here, not in
//! core (ADR-0016: core is HTTP-free; as a newtype — a direct
//! `impl ContextCarrier for http::HeaderMap` would be an orphan violation in
//! this crate).
//!
//! HTTP status is *not* an error: `send` returns the `Response` for 4xx/5xx
//! (reqwest semantics); call `error_for_status()` or map to
//! `AppError::Upstream` at the app edge.
//!
//! Design: [`docs/lld/07-rust-boot-http-client.md`] and
//! [`docs/plans/increment-7-http-client.md`].

mod carrier;
mod client;
mod error;
mod token;

pub use carrier::HeaderMapCarrier;
pub use client::{BootHttpClient, BootHttpClientBuilder, Outbound};
pub use error::ClientError;
pub use token::{TokenError, TokenExchanger};
