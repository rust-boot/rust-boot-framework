//! Protocol-independent propagation contracts and the default policy-driven
//! propagator (ADR-0006 §2/§4, ADR-0012, ADR-0016).
//!
//! Core defines only the generic [`ContextCarrier`]/[`ContextPropagator`]
//! contracts — the HTTP `HeaderMap` binding lives in `rust-boot-web` (incoming)
//! and `rust-boot-http-client` (outgoing); a Kafka binding will live in
//! `rust-boot-messaging` (v2). Core never depends on `http` (ADR-0016).

use crate::context::request_context::{sanitize_correlation, secret_string};
use crate::context::RequestContext;
use crate::error::ContextError;

/// Canonical outbound correlation header (ADR-0012).
pub const CORRELATION_HEADER: &str = "x-correlation-id";
/// Alias header a developer may select via [`CorrelationSource::RequestId`].
pub const REQUEST_ID_HEADER: &str = "x-request-id";
/// W3C trace context header.
pub const TRACEPARENT_HEADER: &str = "traceparent";
/// Authorization header — extracted always, injected only through the
/// allow-listed path ([`DefaultPropagator::inject_authorization`]).
pub const AUTHORIZATION_HEADER: &str = "authorization";

/// A header-like store: HTTP headers (web/http-client), Kafka message headers
/// (messaging, v2), test maps. Keys are compared case-insensitively by the
/// HTTP bindings; core treats them as opaque strings.
pub trait ContextCarrier {
    /// Read a value by key.
    fn get(&self, key: &str) -> Option<&str>;
    /// Write a value by key (overwrite).
    fn set(&mut self, key: &str, value: String);
}

/// Inject/extract a [`RequestContext`] across an execution boundary.
pub trait ContextPropagator: Send + Sync {
    /// Write the approved parts of `context` into `carrier` (outbound).
    fn inject(&self, context: &RequestContext, carrier: &mut dyn ContextCarrier);
    /// Build a [`RequestContext`] from `carrier` (inbound). Implementations
    /// must apply the same sanitization/defaults as [`DefaultPropagator`].
    fn extract(&self, carrier: &dyn ContextCarrier) -> Result<RequestContext, ContextError>;
}

/// Where the correlation id comes from (ADR-0012 — developer's choice).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CorrelationSource {
    /// `x-correlation-id` header (default).
    #[default]
    CorrelationId,
    /// `x-request-id` header.
    RequestId,
    /// The active OpenTelemetry trace id (couples correlation to tracing).
    TraceId,
}

impl CorrelationSource {
    /// The header this source reads/writes, if any (`TraceId` has none — it
    /// travels inside `traceparent`).
    pub fn header_name(self) -> Option<&'static str> {
        match self {
            Self::CorrelationId => Some(CORRELATION_HEADER),
            Self::RequestId => Some(REQUEST_ID_HEADER),
            Self::TraceId => None,
        }
    }
}

/// Correlation-id policy (ADR-0012).
///
/// `deny_unknown_fields` here (2026-12-12): these are nested plain-serde types,
/// invisible to `#[config]`, so a misspelled or wrong-separator key used to bind
/// to *nothing*, silently — the exact trap that made `allowed_hosts:` in the web
/// demo a no-op. Keys stay the kebab canonical of `rename_all` (unchanged from
/// ADR-0012); what changed is that anything not in the schema now fails startup
/// naming the accepted fields. Snake spellings bind once hand-written aliases
/// land (next step); until then they, too, error loudly instead of hiding.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct CorrelationPolicy {
    /// Whether the correlation id propagates at all.
    pub enabled: bool,
    /// Which identifier serves as the correlation id.
    pub source: CorrelationSource,
    /// Echo the id back to the client on the response (web layer).
    pub echo: bool,
    /// Cap on the incoming id length (log-injection/bloat guard).
    pub max_length: usize,
}

impl Default for CorrelationPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            source: CorrelationSource::default(),
            echo: true,
            max_length: 128,
        }
    }
}

/// Credential-forwarding policy (ADR-0006 §4, ADR-0012): off by default; even
/// when enabled, nothing forwards without an explicit host allow-list.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct AuthorizationPolicy {
    /// Master switch for forwarding the incoming bearer token.
    pub enabled: bool,
    /// Exact host names allowed to receive the token.
    pub allowed_hosts: Vec<String>,
}

impl AuthorizationPolicy {
    /// Whether `host` may receive the incoming Authorization value.
    pub fn allows_host(&self, host: &str) -> bool {
        self.enabled && self.allowed_hosts.iter().any(|h| h == host)
    }
}

/// W3C trace-context propagation switch (ADR-0012: on by default).
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct TracingPolicy {
    /// Propagate `traceparent` (and extract trace/span ids).
    pub enabled: bool,
}

impl Default for TracingPolicy {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Full propagation policy — the typed form of ADR-0012's `context:` config.
/// Defaults: trace + correlation on, arbitrary-header whitelist empty,
/// authorization off with empty allow-list, cookies never (enforced by the
/// http-client, not representable here).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct PropagationPolicy {
    /// Correlation-id behavior.
    pub correlation: CorrelationPolicy,
    /// Credential forwarding.
    pub authorization: AuthorizationPolicy,
    /// W3C trace context.
    pub tracing: TracingPolicy,
    /// Whitelist of arbitrary attribute keys to propagate. Empty by default —
    /// nothing leaks unless explicitly listed.
    pub headers: Vec<String>,
}

/// The `context.*` config subtree (ADR-0012, increment-11 plan R7): the
/// runtime *values* for the compile-time propagation machinery. Bound as a
/// config component by the `#[config]` descriptor (prefix `context`), so
/// `web` (`build_root_router`) and autoconfigure modules can read the
/// policy without a second config surface.
///
/// Note on paths: ADR-0012 §1 sketches `context.correlation.source`; the
/// shipped tree nests correlation **inside** the policy
/// (`context.propagation.correlation.*`) — one type, no duplicate identity.
/// The divergence is recorded in the LLD-08/ADR-0012 docs-sync.
#[rust_boot_core::config(prefix = "context", strict)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    /// The full propagation policy (secure-by-default per ADR-0012).
    pub propagation: PropagationPolicy,
}

/// The policy-driven propagator used by web/http-client/messaging.
///
/// Security invariants enforced here (ADR-0006 §4):
/// - `inject` **never** writes `authorization` — credential forwarding goes
///   through [`DefaultPropagator::allows_authorization_to`] +
///   [`DefaultPropagator::inject_authorization`] only.
/// - only whitelisted attributes propagate; cookies are never touched.
#[derive(Clone, Debug, Default)]
pub struct DefaultPropagator {
    /// The active policy.
    pub policy: PropagationPolicy,
}

impl DefaultPropagator {
    /// A propagator with the ADR-0012 defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// With an explicit policy (from config binding, later increment).
    pub fn with_policy(policy: PropagationPolicy) -> Self {
        Self { policy }
    }

    /// Resolve the correlation id per ADR-0012: configured source → sanitize →
    /// fall back to a generated UUID when absent/empty. `active_trace_id` is
    /// the trace id for the request (used by [`CorrelationSource::TraceId`]).
    pub fn resolve_correlation(
        &self,
        carrier: &dyn ContextCarrier,
        active_trace_id: Option<&str>,
    ) -> String {
        let max = self.policy.correlation.max_length;
        let raw = match self.policy.correlation.source {
            CorrelationSource::TraceId => active_trace_id.map(str::to_string),
            source => source
                .header_name()
                .and_then(|h| carrier.get(h))
                .filter(|v| !v.is_empty())
                .map(str::to_string),
        };
        raw.map(|r| sanitize_correlation(&r, max))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::context::generate_correlation_id(max))
    }

    /// Host gate for outbound credentials — call before
    /// [`Self::inject_authorization`] (ADR-0006 §4).
    pub fn allows_authorization_to(&self, host: &str) -> bool {
        self.policy.authorization.allows_host(host)
    }

    /// Inject the Authorization credential. **Only** call after
    /// [`Self::allows_authorization_to`] returned true for the target host.
    pub fn inject_authorization(&self, context: &RequestContext, carrier: &mut dyn ContextCarrier) {
        if let Some(secret) = context.security().authorization() {
            use secrecy::ExposeSecret;
            carrier.set(AUTHORIZATION_HEADER, secret.expose_secret().to_string());
        }
    }
}

impl ContextPropagator for DefaultPropagator {
    fn inject(&self, context: &RequestContext, carrier: &mut dyn ContextCarrier) {
        if self.policy.correlation.enabled {
            if let Some(header) = self.policy.correlation.source.header_name() {
                carrier.set(header, context.correlation_id().to_string());
            }
        }
        if self.policy.tracing.enabled {
            if let (Some(trace), Some(span)) = (context.trace_id(), context.span_id()) {
                // v0.1: flags hardcoded `01` (sampled). The authoritative W3C
                // state is emitted by tracing-opentelemetry in
                // rust-boot-observability (ADR-0006 §5); this is the
                // protocol-independent fallback for non-HTTP-aware paths.
                carrier.set(TRACEPARENT_HEADER, format!("00-{trace}-{span}-01"));
            }
        }
        for name in &self.policy.headers {
            if let Some(value) = context.attributes().get(name) {
                carrier.set(name, value.to_string());
            }
        }
        // Authorization is deliberately NOT injected here.
    }

    fn extract(&self, carrier: &dyn ContextCarrier) -> Result<RequestContext, ContextError> {
        let (trace_id, span_id) = if self.policy.tracing.enabled {
            carrier
                .get(TRACEPARENT_HEADER)
                .and_then(parse_traceparent)
                .unzip()
        } else {
            (None, None)
        };

        let mut builder = RequestContext::builder();
        if self.policy.correlation.enabled {
            let correlation = self.resolve_correlation(carrier, trace_id.as_deref());
            builder = builder.correlation_id(correlation);
        }
        if let (Some(trace), Some(span)) = (&trace_id, &span_id) {
            builder = builder.trace(trace.clone(), span.clone());
        }
        if let Some(value) = carrier.get(AUTHORIZATION_HEADER).filter(|v| !v.is_empty()) {
            builder = builder.authorization(secret_string(value));
        }
        for name in &self.policy.headers {
            if let Some(value) = carrier.get(name) {
                builder = builder.attribute(name.clone(), value.to_string());
            }
        }
        Ok(builder.build())
    }
}

/// Parse a W3C `traceparent` (`version-traceid-parentid-flags`). Returns
/// `(trace_id, span_id)` only for structurally valid, non-zero ids.
fn parse_traceparent(value: &str) -> Option<(String, String)> {
    let mut parts = value.split('-');
    let version = parts.next()?;
    let trace_id = parts.next()?;
    let span_id = parts.next()?;
    let flags = parts.next()?;
    if parts.next().is_some() {
        return None; // too many segments
    }
    let valid_hex = |s: &str, len: usize| {
        s.len() == len && s.chars().all(|c| c.is_ascii_hexdigit()) && s.bytes().any(|b| b != b'0')
    };
    if version.len() != 2 || flags.len() != 2 {
        return None;
    }
    if !valid_hex(trace_id, 32) || !valid_hex(span_id, 16) {
        return None;
    }
    Some((trace_id.to_string(), span_id.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Nested policy types are `deny_unknown_fields`: the whole point is that the
    /// invisible-to-`#[config]` depth now refuses what it used to silently drop.
    #[test]
    fn policy_rejects_unknown_keys_naming_the_fields() {
        let err = serde_json::from_str::<AuthorizationPolicy>(
            r#"{"enabled":true,"allowed_hosts":["a"]}"#,
        )
        .expect_err("snake is not an accepted spelling until aliases land");
        let msg = err.to_string();
        assert!(msg.contains("allowed_hosts"), "names the key: {msg}");
        assert!(msg.contains("allowed-hosts"), "names the canonical: {msg}");

        let err = serde_json::from_str::<CorrelationPolicy>(r#"{"echoo":true}"#)
            .expect_err("typo must fail, not no-op");
        assert!(err.to_string().contains("echoo"), "{err}");
    }

    /// Strictness did not move the accepted spelling: kebab canonical still binds,
    /// and absent keys still fall back to the ADR-0012 secure defaults.
    #[test]
    fn policy_keeps_kebab_canonical_and_defaults() {
        let p: PropagationPolicy = serde_json::from_str(
            r#"{"headers":["x-tenant-id"],"authorization":{"enabled":true,"allowed-hosts":["pay.internal"]}}"#,
        )
        .unwrap();
        assert!(p.authorization.enabled);
        assert_eq!(p.authorization.allowed_hosts, vec!["pay.internal"]);
        assert!(p.correlation.enabled, "absent key keeps default");
        assert_eq!(p.correlation.max_length, 128);
    }

    /// HTTP-flavored test carrier: keys normalized to lowercase.
    #[derive(Default)]
    struct TestCarrier(HashMap<String, String>);

    impl ContextCarrier for TestCarrier {
        fn get(&self, key: &str) -> Option<&str> {
            self.0.get(&key.to_ascii_lowercase()).map(String::as_str)
        }
        fn set(&mut self, key: &str, value: String) {
            self.0.insert(key.to_ascii_lowercase(), value);
        }
    }

    const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    const SPAN: &str = "00f067aa0ba902b7";

    #[test]
    fn defaults_match_adr_0012() {
        let p = PropagationPolicy::default();
        assert!(p.correlation.enabled && p.correlation.echo);
        assert_eq!(p.correlation.source, CorrelationSource::CorrelationId);
        assert_eq!(p.correlation.max_length, 128);
        assert!(p.tracing.enabled);
        assert!(p.headers.is_empty(), "arbitrary whitelist empty by default");
        assert!(!p.authorization.enabled);
        assert!(p.authorization.allowed_hosts.is_empty());
    }

    #[test]
    fn inject_never_leaks_authorization() {
        let policy = PropagationPolicy {
            headers: vec!["x-tenant-id".into()],
            ..Default::default()
        };
        let prop = DefaultPropagator::with_policy(policy);
        let ctx = RequestContext::builder()
            .correlation_id("req-1001")
            .trace(TRACE, SPAN)
            .authorization(secret_string("Bearer abc123"))
            .attribute("x-tenant-id", "acme")
            .build();

        let mut carrier = TestCarrier::default();
        prop.inject(&ctx, &mut carrier);

        assert_eq!(carrier.get(CORRELATION_HEADER), Some("req-1001"));
        assert_eq!(
            carrier.get(TRACEPARENT_HEADER),
            Some(format!("00-{TRACE}-{SPAN}-01").as_str())
        );
        assert_eq!(carrier.get("x-tenant-id"), Some("acme"));
        assert_eq!(
            carrier.get(AUTHORIZATION_HEADER),
            None,
            "auth must never be auto-injected"
        );
    }

    #[test]
    fn authorization_is_gated_by_host_allowlist() {
        let mut prop = DefaultPropagator::new();
        assert!(!prop.allows_authorization_to("account-service.internal"));

        prop.policy.authorization.enabled = true;
        prop.policy
            .authorization
            .allowed_hosts
            .push("account-service.internal".into());

        assert!(prop.allows_authorization_to("account-service.internal"));
        assert!(!prop.allows_authorization_to("evil.example.com"));

        let ctx = RequestContext::builder()
            .authorization(secret_string("Bearer abc123"))
            .build();
        let mut carrier = TestCarrier::default();
        prop.inject_authorization(&ctx, &mut carrier);
        assert_eq!(carrier.get(AUTHORIZATION_HEADER), Some("Bearer abc123"));
    }

    #[test]
    fn extract_roundtrips() {
        let policy = PropagationPolicy {
            headers: vec!["x-tenant-id".into()],
            ..Default::default()
        };
        let prop = DefaultPropagator::with_policy(policy);

        let mut carrier = TestCarrier::default();
        carrier.set(CORRELATION_HEADER, "req-2002".into());
        carrier.set(TRACEPARENT_HEADER, format!("00-{TRACE}-{SPAN}-01"));
        carrier.set(AUTHORIZATION_HEADER, "Bearer xyz".into());
        carrier.set("x-tenant-id", "acme".into());

        let ctx = prop.extract(&carrier).expect("extract");
        assert_eq!(ctx.correlation_id(), "req-2002");
        assert_eq!(ctx.trace_id(), Some(TRACE));
        assert_eq!(ctx.span_id(), Some(SPAN));
        assert_eq!(ctx.security().expose_authorization(), Some("Bearer xyz"));
        assert_eq!(ctx.attributes().get("x-tenant-id"), Some("acme"));

        // and injecting that context reproduces the wire form
        let mut out = TestCarrier::default();
        prop.inject(&ctx, &mut out);
        assert_eq!(out.get(CORRELATION_HEADER), Some("req-2002"));
        assert_eq!(
            out.get(TRACEPARENT_HEADER),
            Some(format!("00-{TRACE}-{SPAN}-01").as_str())
        );
    }

    #[test]
    fn correlation_sources_are_configurable() {
        // request-id source wins over correlation-id header
        let prop = DefaultPropagator::with_policy(PropagationPolicy {
            correlation: CorrelationPolicy {
                source: CorrelationSource::RequestId,
                ..Default::default()
            },
            ..Default::default()
        });
        let mut carrier = TestCarrier::default();
        carrier.set(CORRELATION_HEADER, "cid-ignored".into());
        carrier.set(REQUEST_ID_HEADER, "rid-1".into());
        assert_eq!(prop.extract(&carrier).unwrap().correlation_id(), "rid-1");

        // trace-id source collapses correlation into the trace id
        let prop = DefaultPropagator::with_policy(PropagationPolicy {
            correlation: CorrelationPolicy {
                source: CorrelationSource::TraceId,
                ..Default::default()
            },
            ..Default::default()
        });
        let mut carrier = TestCarrier::default();
        carrier.set(TRACEPARENT_HEADER, format!("00-{TRACE}-{SPAN}-01"));
        assert_eq!(prop.extract(&carrier).unwrap().correlation_id(), TRACE);
        // TraceId source has no header to inject
        let ctx = prop.extract(&carrier).unwrap();
        let mut out = TestCarrier::default();
        prop.inject(&ctx, &mut out);
        assert_eq!(out.get(CORRELATION_HEADER), None);
        assert_eq!(out.get(REQUEST_ID_HEADER), None);
    }

    #[test]
    fn missing_correlation_is_generated_and_sanitized() {
        let prop = DefaultPropagator::new();
        let carrier = TestCarrier::default();
        let generated = prop.extract(&carrier).unwrap();
        assert_eq!(generated.correlation_id().len(), 36, "uuid fallback");

        let mut carrier = TestCarrier::default();
        carrier.set(CORRELATION_HEADER, "../evil\r\nINJECT: x".into());
        let sanitized = prop.extract(&carrier).unwrap();
        let id = sanitized.correlation_id();
        assert!(
            !id.contains('\r') && !id.contains('\n') && !id.contains('/'),
            "{id}"
        );
    }

    #[test]
    fn traceparent_validation_rejects_garbage() {
        let valid = format!("00-{TRACE}-{SPAN}-01");
        assert!(parse_traceparent(&valid).is_some());
        assert!(parse_traceparent("garbage").is_none());
        assert!(parse_traceparent("00-short-01").is_none());
        assert!(parse_traceparent(&format!("00-{}-{SPAN}-01", "0".repeat(32))).is_none()); // all-zero trace
        assert!(parse_traceparent(&format!("00-{TRACE}-{}-01", "0".repeat(16))).is_none()); // all-zero span
        assert!(
            parse_traceparent(&format!("00-zz92f3577b34da6a3ce929d0e0e4736-{SPAN}-01")).is_none()
        ); // non-hex
        assert!(parse_traceparent(&format!("00-{TRACE}-{SPAN}-01-extra")).is_none());
        // too many segments
    }
}
