#![forbid(unsafe_code)]

//! `rust-boot-http-client` — outbound HTTP with policy-driven context
//! propagation (ADR-0006 §3/§6, ADR-0012).
//!
//! [`BootHttpClient`] wraps `reqwest` so application code reads plainly —
//! `client.get(url).send().await?` (or [`send`](BootHttpClient::send)) —
//! with no manual header plumbing. Before executing, it takes the
//! `RequestContext` (explicit `send_with` or ambient `current_context`), and
//! injects through the same core [`rust_boot_core::DefaultPropagator`] the web layer uses
//! inbound — correlation id per the configured source, W3C `traceparent`
//! (bridged from the active OpenTelemetry span when `rust-boot-observability`
//! is initialized, or from `RequestContext` trace fields otherwise), and the
//! whitelist's attributes. `Authorization` follows the secure-by-default gate:
//! **nothing** unless `authorization.enabled` **and** the target host is
//! allow-listed (or a [`TokenExchanger`] is configured); cookies are never
//! propagated.
//!
//! The outbound `HeaderMap` binding ([`HeaderMapCarrier`]) lives here rather
//! than in `rust-boot-core`, keeping core HTTP-independent.
//!
//! HTTP status is *not* an error: `send` returns the `Response` for 4xx/5xx
//! (reqwest semantics); call `error_for_status()` or map to an application
//! error at the app edge.

mod carrier;
mod client;
mod clients;
mod config;
mod error;
mod token;

pub use carrier::HeaderMapCarrier;
pub use client::{BootHttpClient, BootHttpClientBuilder, HttpVersion, Outbound, TlsError};
pub use clients::{HttpClient, HttpClients};
pub use config::HttpClientSettings;
pub use error::ClientError;
pub use token::{TokenError, TokenExchanger};
