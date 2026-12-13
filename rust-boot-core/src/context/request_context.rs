//! Immutable request-scoped context: protocol-independent metadata, application
//! attributes, and typed credentials (ADR-0006 §2, ADR-0013).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use secrecy::{ExposeSecret, SecretString};
use uuid::Uuid;

/// Unique id of one request-context instance (provisional: UUIDv4, LLD-01).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ContextId(Uuid);

impl ContextId {
    /// Generate a fresh id.
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// The underlying UUID.
    pub fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl fmt::Display for ContextId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Observability identifiers. Trace ids originate from the active OpenTelemetry
/// trace (ADR-0006 §5); these fields mirror them for log correlation and
/// downstream propagation — never a parallel tracing system.
#[derive(Clone, Debug, Default)]
pub struct ContextMetadata {
    /// Business/request identifier (ADR-0012); always non-empty after build.
    pub correlation_id: String,
    /// W3C trace id (32 hex chars), if extracted.
    pub trace_id: Option<String>,
    /// W3C span/parent id (16 hex chars), if extracted.
    pub span_id: Option<String>,
}

/// Application metadata (tenant id, user id, whitelisted headers…).
///
/// **Never credentials** — those belong in [`SecurityContext`] so they can be
/// redacted and excluded from propagation by construction (ADR-0006 §2).
#[derive(Clone, Debug, Default)]
pub struct ContextAttributes {
    values: HashMap<String, String>,
}

impl ContextAttributes {
    /// Look up an attribute.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Insert/overwrite an attribute.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>) -> Option<String> {
        self.values.insert(key.into(), value.into())
    }

    /// Iterate all attributes (unordered).
    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.values.iter()
    }

    /// Number of attributes.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether there are no attributes.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// Typed credentials (ADR-0006 §2). Backed by `secrecy::SecretString`
/// (ADR-0013): redacted `Debug`, zeroized on drop, **not `Clone`**, value
/// accessible only via [`ExposeSecret::expose_secret`].
#[derive(Debug, Default)]
pub struct SecurityContext {
    authorization: Option<SecretString>,
}

impl SecurityContext {
    /// Wrap an already-secret authorization value.
    pub fn new(authorization: Option<SecretString>) -> Self {
        Self { authorization }
    }

    /// The authorization secret (opaque handle).
    pub fn authorization(&self) -> Option<&SecretString> {
        self.authorization.as_ref()
    }

    /// Convenience for framework internals (http-client injection) — the only
    /// sanctioned path that reveals the credential. Never log the result.
    pub fn expose_authorization(&self) -> Option<&str> {
        self.authorization.as_ref().map(|s| s.expose_secret())
    }
}

/// Immutable request-scoped context (ADR-0006 §1).
///
/// Created once per inbound operation (by `ContextLayer` in `rust-boot-web`,
/// v2), shared as `Arc<RequestContext>` via task-local scope ([`with_context`])
/// or explicit passing. `Debug` is safe to derive: `SecretString` redacts.
///
/// [`with_context`]: super::task_local::with_context
#[derive(Debug)]
pub struct RequestContext {
    id: ContextId,
    metadata: ContextMetadata,
    attributes: ContextAttributes,
    security: SecurityContext,
}

impl RequestContext {
    /// Start building a context. Correlation id defaults to a generated UUID
    /// (ADR-0012: incoming-then-generate happens in the propagator/extractor,
    /// the builder is for explicit/programmatic construction).
    pub fn builder() -> RequestContextBuilder {
        RequestContextBuilder::default()
    }

    /// This context's unique id.
    pub fn id(&self) -> ContextId {
        self.id
    }

    /// Return a context with its W3C trace/span ids overwritten (the
    /// observability bridge — the authoritative ids come from the active
    /// OpenTelemetry span created by `rust-boot-observability`, ADR-0006 §5
    /// "never a parallel store"). The clone-on-consume shape keeps
    /// [`RequestContext`] immutable-for-the-request while letting the layer
    /// attach ids that did not exist at extract time.
    #[must_use]
    pub fn with_trace_ids(mut self, trace_id: Option<String>, span_id: Option<String>) -> Self {
        self.metadata.trace_id = trace_id;
        self.metadata.span_id = span_id;
        self
    }

    /// The resolved correlation id (never empty).
    pub fn correlation_id(&self) -> &str {
        &self.metadata.correlation_id
    }

    /// W3C trace id, if any.
    pub fn trace_id(&self) -> Option<&str> {
        self.metadata.trace_id.as_deref()
    }

    /// W3C span id, if any.
    pub fn span_id(&self) -> Option<&str> {
        self.metadata.span_id.as_deref()
    }

    /// Full observability metadata.
    pub fn metadata(&self) -> &ContextMetadata {
        &self.metadata
    }

    /// Application attributes.
    pub fn attributes(&self) -> &ContextAttributes {
        &self.attributes
    }

    /// Typed credentials.
    pub fn security(&self) -> &SecurityContext {
        &self.security
    }

    /// The current task's context, if inside a [`with_context`]/`BootTask`
    /// scope (HLD-04 §8 API). `None` outside any scope — never panics.
    ///
    /// [`with_context`]: super::task_local::with_context
    pub fn current() -> Option<Arc<RequestContext>> {
        super::task_local::current_context()
    }
}

/// Builder for [`RequestContext`].
#[derive(Debug, Default)]
pub struct RequestContextBuilder {
    correlation_id: Option<String>,
    trace_id: Option<String>,
    span_id: Option<String>,
    authorization: Option<SecretString>,
    attributes: ContextAttributes,
}

impl RequestContextBuilder {
    /// Set the correlation id explicitly (already sanitized/resolved by the
    /// caller — e.g. `DefaultPropagator::extract`).
    pub fn correlation_id(mut self, id: impl Into<String>) -> Self {
        self.correlation_id = Some(id.into());
        self
    }

    /// Set W3C trace + span ids together.
    pub fn trace(mut self, trace_id: impl Into<String>, span_id: impl Into<String>) -> Self {
        self.trace_id = Some(trace_id.into());
        self.span_id = Some(span_id.into());
        self
    }

    /// Attach the incoming authorization credential.
    pub fn authorization(mut self, token: SecretString) -> Self {
        self.authorization = Some(token);
        self
    }

    /// Add an application attribute (never credentials).
    pub fn attribute(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.attributes.insert(key, value);
        self
    }

    /// Finish. Generates a UUID correlation id if none was set.
    pub fn build(self) -> RequestContext {
        RequestContext {
            id: ContextId::new(),
            metadata: ContextMetadata {
                correlation_id: self
                    .correlation_id
                    .unwrap_or_else(|| generate_correlation_id(128)),
                trace_id: self.trace_id,
                span_id: self.span_id,
            },
            attributes: self.attributes,
            security: SecurityContext::new(self.authorization),
        }
    }
}

/// Generate a fresh correlation id (UUIDv4, capped at `max_length`).
pub fn generate_correlation_id(max_length: usize) -> String {
    sanitize_correlation(&Uuid::new_v4().to_string(), max_length)
}

/// Wrap a raw credential into a `SecretString` (ADR-0013). Single place that
/// knows the `secrecy` construction API.
pub fn secret_string(value: &str) -> SecretString {
    SecretString::new(value.to_string().into_boxed_str())
}

/// Strip anything but `[A-Za-z0-9._:-]` and cap the length — wire values are
/// untrusted, and correlation ids end up in logs (ADR-0012: log-injection and
/// log-bloat guard; CRLF cannot survive this filter).
pub(crate) fn sanitize_correlation(raw: &str, max_length: usize) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '='))
        .take(max_length)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_generates_correlation_when_unset() {
        let ctx = RequestContext::builder().build();
        assert_eq!(ctx.correlation_id().len(), 36, "uuid v4 hyphenated");
        assert!(ctx.trace_id().is_none());
        assert!(ctx.security().authorization().is_none());
    }

    #[test]
    fn builder_keeps_explicit_values() {
        let ctx = RequestContext::builder()
            .correlation_id("req-1001")
            .trace("4bf92f3577b34da6a3ce929d0e0e4736", "00f067aa0ba902b7")
            .attribute("x-tenant-id", "acme")
            .build();
        assert_eq!(ctx.correlation_id(), "req-1001");
        assert_eq!(ctx.trace_id(), Some("4bf92f3577b34da6a3ce929d0e0e4736"));
        assert_eq!(ctx.span_id(), Some("00f067aa0ba902b7"));
        assert_eq!(ctx.attributes().get("x-tenant-id"), Some("acme"));
    }

    /// ADR-0013: secrets must never leak through Debug — even a framework bug
    /// that logs the whole context stays safe.
    #[test]
    fn secret_debug_is_redacted() {
        let ctx = RequestContext::builder()
            .authorization(secret_string("super-secret-token"))
            .build();
        let dbg = format!("{ctx:?}");
        assert!(
            !dbg.contains("super-secret-token"),
            "secret leaked via Debug: {dbg}"
        );
        // explicit access still works
        assert_eq!(
            ctx.security().expose_authorization(),
            Some("super-secret-token")
        );
    }

    #[test]
    fn sanitize_strips_crlf_and_caps() {
        let s = sanitize_correlation("../evil\r\nINJECT: x", 64);
        assert!(
            !s.contains('\r') && !s.contains('\n') && !s.contains('/'),
            "{s}"
        );
        let long = "a".repeat(500);
        assert_eq!(sanitize_correlation(&long, 128).len(), 128);
    }
}
