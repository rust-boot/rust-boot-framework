#![deny(unsafe_code)]

//! `rust-boot-observability` — the tracing/logging/OTel pipeline and the
//! metrics recorder.
//!
//! [`fn@init`] installs the process subscriber stack:
//!
//! - **fmt layer** — `tracing-subscriber` with an `EnvFilter` (default
//!   `info`, overridable via `observability.log_filter` / `RUST_LOG`),
//!   text/pattern formatting (`observability.log-pattern`), or JSON format
//!   (`observability.json-logs`).
//! - **OTel layer** — `tracing-opentelemetry` over an SDK `TracerProvider`;
//!   OTLP/HTTP export (via `reqwest`, with no gRPC dependency) is attached
//!   **only when `observability.otlp-endpoint` is set**, while the provider is
//!   always installed so local spans carry authoritative W3C trace ids and
//!   `RequestContext` trace ids match exported ids. Sampling is parent-based,
//!   always-on.
//! - **metrics recorder** — `metrics-exporter-prometheus` (install-once);
//!   scrape text is exposed via [`prometheus_scrape`] (and served over HTTP by
//!   `rust-boot-actuator`'s `/metrics` endpoint).
//!
//! [`request_span`] and [`current_trace_ids`] bridge the active OpenTelemetry
//! span into `RequestContext` so logs, contexts, and outbound HTTP/messaging
//! calls share one trace.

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
