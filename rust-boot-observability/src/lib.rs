//! `rust-boot-observability` — the tracing/logging/OTel pipeline and the
//! metrics recorder (ADR-0006 §5: integrate, don't duplicate; LLD-08).
//!
//! [`fn@init`] installs the process subscriber stack:
//!
//! - **fmt layer** — `tracing-subscriber` with an `EnvFilter` (default
//!   `info`, overridable via `observability.log_filter` / `RUST_LOG`) and an
//!   optional JSON format (`observability.json-logs`).
//! - **OTel layer** — `tracing-opentelemetry` over an SDK `TracerProvider`;
//!   OTLP/HTTP export (reqwest — no gRPC in the tree) is attached **only
//!   when `observability.otlp-endpoint` is set**, but the provider is always
//!   installed: local spans still carry authoritative W3C trace ids, so
//!   `RequestContext` trace ids and exported ids agree with or without a
//!   collector (increment 8 plan D7). Sampling: parent-based, always-on (D5).
//! - **metrics recorder** — `metrics-exporter-prometheus` (install-once);
//!   exposition over HTTP is actuator's job (increment 10); the scrape text
//!   is available through [`prometheus_scrape`].
//!
//! The span-field contract (ADR-0006 §5) and the trace-id bridge land in
//! step 2 (`request_span` / `current_trace_ids`): the OTel trace becomes
//! the *only* trace-id store; web and http-client read context, never a
//! parallel map.
//!
//! Design: `docs/lld/08-rust-boot-observability.md` and
//! `docs/plans/increment-8-observability.md`.

mod config;
mod format;
mod init;
mod metrics;
mod redact;
mod span;

pub use config::{LogFormat, ObservabilityConfig, DEFAULT_LOG_PATTERN};
pub use format::{PatternError, PatternFormat};
pub use init::{build_provider, init, init_with, ObservabilityError, ObservabilityGuard};
pub use metrics::{install_recorder, prometheus_scrape};
pub use redact::{serialize_opt_secret_redacted, serialize_secret_redacted};
pub use span::{current_trace_ids, request_span, span_ids, SpanInputs};
