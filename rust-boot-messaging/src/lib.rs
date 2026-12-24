#![forbid(unsafe_code)]

//! `rust-boot-messaging` — the `ContextCarrier` binding for message headers,
//! plus a dummy in-process transport.
//!
//! **v1 boundary:** there is **no broker here** (no Kafka, AMQP, or Redis).
//! This crate ships the broker-independent contract: the header carrier type,
//! envelope/handler traits, propagation rules, and [`LoopbackBus`] for
//! in-process testing.
//!
//! ## Security propagation rule
//!
//! Events propagate **correlation id, W3C trace context, and explicitly
//! whitelisted attributes** — and **never** the incoming `Authorization`
//! credential.
//!
//! The rule is enforced *structurally* on both edges:
//!
//! - **outbound** — [`publish_headers`] takes no credential argument, core's
//!   inject path never writes `Authorization` (it lives in
//!   [`rust_boot_core::SecurityContext`], which is only read by explicit
//!   host-gated propagation in `rust-boot-http-client`), **and** the
//!   credential header name is stripped regardless of `policy.headers`.
//! - **inbound** — [`consume_context`] extracts through a no-credential carrier
//!   view, so a forged message cannot mint a [`rust_boot_core::SecurityContext`].
//!
//! ## The dummy transport
//!
//! [`LoopbackBus`] delivers inline, in subscription order, and restores the
//! captured context around each handler — the same capture-at-publish /
//! restore-at-consume shape a broker adapter implements, with no threads or
//! persistence. It is a test and documentation substrate rather than a
//! production broker.
//!
//! ```
//! use rust_boot_core::RequestContext;
//! use rust_boot_messaging::{consume_context, publish_headers};
//! use rust_boot_core::PropagationPolicy;
//!
//! let policy = PropagationPolicy::default();
//! let ctx = RequestContext::builder().correlation_id("order-1").build();
//!
//! let headers = publish_headers(&policy, &ctx);
//! assert_eq!(headers.get("x-correlation-id"), Some("order-1"));
//!
//! let restored = consume_context(&policy, &headers).unwrap();
//! assert_eq!(restored.correlation_id(), "order-1");
//! // even if a foreign producer injected one, a message cannot carry creds:
//! assert!(restored.security().authorization().is_none());
//! ```

mod carrier;
mod envelope;
mod loopback;
mod propagate;

pub use carrier::MessageHeaders;
pub use envelope::{MessageEnvelope, MessageError, MessageHandler, CONTENT_TYPE_HEADER};
pub use loopback::LoopbackBus;
pub use propagate::{consume_context, publish_from_current, publish_headers};

/// Re-export so a handler implementation can reach the attribute without
/// depending on `rust-boot-core` directly.
pub use rust_boot_core::async_trait;
