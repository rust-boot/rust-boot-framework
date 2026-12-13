//! `rust-boot-messaging` — the `ContextCarrier` binding for message headers,
//! plus a dummy in-process transport (ADR-0006 §6/§7, HLD-04 §7).
//!
//! **v1 boundary, stated plainly:** there is **no broker here** — no Kafka, no
//! AMQP, no Redis. A real transport needs its own ADR and dependency decisions
//! (LLD-08 §4); what this crate ships instead is the part that does *not*
//! depend on that choice: the carrier type events will carry context on, the
//! handler contract, and the propagation rules. A v2 adapter is then a
//! header-map translation at its own edge, not a core change.
//!
//! ## The rule (HLD-04 §7)
//!
//! Events propagate **correlation id, W3C trace context, and explicitly
//! whitelisted attributes** — and **never** the incoming `Authorization`
//! credential. Credentials and trace metadata have different risk profiles: a
//! trace id is safe to fan out across consumers, a bearer token would
//! silently grant every consumer the caller's identity.
//!
//! The rule is enforced *structurally*, not by convention (increment-12 plan
//! D5), on both edges:
//!
//! - **outbound** — [`publish_headers`] takes no credential argument, core's
//!   inject path never writes `Authorization` (it lives in
//!   [`rust_boot_core::SecurityContext`], which propagation reads only through an
//!   explicit host-gated call in `rust-boot-http-client`), **and** the
//!   credential header name is stripped whatever `policy.headers` says. That
//!   last clause closes a real config path: the whitelist governs
//!   *attributes*, and core's `extract` copies an inbound header of a
//!   whitelisted name into attributes — so `headers = ["authorization"]` would
//!   otherwise smuggle the caller's bearer to every consumer of a topic, for the
//!   topic's whole retention window.
//! - **inbound** — [`consume_context`] extracts through a no-credential carrier
//!   view, because core's [`rust_boot_core::ContextPropagator::extract`] *does* honour an
//!   inbound `authorization` header (correct for HTTP). A message can be forged
//!   by any producer, so it must not be able to mint a
//!   [`rust_boot_core::SecurityContext`].
//!
//! ## The dummy transport
//!
//! [`LoopbackBus`] delivers inline, in subscription order, and restores the
//! captured context around each handler — the same capture-at-publish /
//! restore-at-consume shape a broker adapter will implement, with no threads,
//! no persistence, and no ordering surprises to debug around (plan D7). It is a
//! test and documentation substrate; registering it in a real app would be a
//! bug, which is exactly why no autoconfigure module defaults it (ADR-0001).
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
