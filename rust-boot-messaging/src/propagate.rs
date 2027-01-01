//! The propagation rules for events (HLD-04 §7, increment-12 plan D5):
//! correlation/trace/tenant out, credentials never — in **both** directions.

use rust_boot_core::{
    context::AUTHORIZATION_HEADER, ContextCarrier, ContextError, ContextPropagator,
    DefaultPropagator, PropagationPolicy, RequestContext,
};

/// Stamp the headers an outbound message should carry, from an explicit
/// context.
///
/// There is **no credential argument** on this function: core's inject path
/// writes correlation, `traceparent`, and whitelisted attributes, and never
/// touches `Authorization` (unlike the HTTP client, which must ask its
/// host-gated policy whether a bearer may ride). Outbound credentials are
/// therefore impossible *by construction*, not by configuration — a
/// misconfigured `context.propagation.authorization` cannot leak a token into
/// a topic that a hundred consumers read.
#[must_use]
pub fn publish_headers(
    policy: &PropagationPolicy,
    context: &RequestContext,
) -> crate::MessageHeaders {
    let mut headers = crate::MessageHeaders::new();
    DefaultPropagator::with_policy(policy.clone()).inject(context, &mut headers);
    // The one config-reachable credential path closed here rather than in core.
    //
    // `policy.headers` whitelists *attributes*, and core's `extract` copies an
    // inbound header of a whitelisted name into attributes — so
    // `context.propagation.headers = ["authorization"]` turns the caller's
    // bearer into an ordinary propagating value. For HTTP that has a compensating
    // control (a named peer host, and the credential means "the caller to that
    // host"); for an event it does not: there is no peer, every consumer of the
    // topic gets it, and it stays readable for the topic's whole retention
    // window. So the credential name is dropped on publish **whatever the config
    // says**, and `consume_context` hides it on the way back in.
    //
    // Core deliberately keeps its whitelist semantics (ADR-0012: an attribute is
    // app-owned data the app chose to name) — the credential rule is a messaging
    // rule, enforced at the messaging edge.
    headers.remove(AUTHORIZATION_HEADER);
    headers
}

/// Stamp from the ambient task-local context (ADR-0009) — the ergonomic form
/// for a handler that publishes while serving a request.
///
/// Publishing **outside** any context scope is legal (timers, startup jobs, a
/// CLI) and yields empty headers rather than a fabricated correlation id: the
/// minting decision belongs to the consumer's extraction (ADR-0012), so two
/// publishers inside one scope share a correlation while an unscoped publisher
/// does not invent a bogus join key.
#[must_use]
pub fn publish_from_current(policy: &PropagationPolicy) -> crate::MessageHeaders {
    match RequestContext::current() {
        Some(ctx) => publish_headers(policy, &ctx),
        None => crate::MessageHeaders::new(),
    }
}

/// Rebuild the consumer-side context from message headers.
///
/// Unlike HTTP, a message has no trusted sender: any producer can write any
/// header, including `authorization`. Core's
/// [`rust_boot_core::ContextPropagator::extract`]
/// honours an inbound `authorization` header (right for a request, where the
/// credential belongs to the caller), so extraction here runs through
/// `NoCredential` and the restored context has an empty
/// [`SecurityContext`](rust_boot_core::SecurityContext) — a message cannot
/// mint credentials for the code that handles it.
pub fn consume_context(
    policy: &PropagationPolicy,
    headers: &crate::MessageHeaders,
) -> Result<RequestContext, ContextError> {
    DefaultPropagator::with_policy(policy.clone()).extract(&NoCredential(headers))
}

/// Remove the credential header from a header map.
///
/// Used at both transport edges (ADR-0031 §6): outbound adapters call it before
/// publishing so a manually inserted `authorization` header cannot bypass
/// [`publish_headers`], and inbound adapters call it before exposing headers to a
/// handler so a forged credential is not readable through
/// [`MessageEnvelope::headers`](crate::MessageEnvelope::headers).
pub(crate) fn strip_credential_header(headers: &mut crate::MessageHeaders) {
    headers.remove(AUTHORIZATION_HEADER);
}

/// Read-only carrier view that hides the credential header (plan D5).
///
/// `set` is uncallable through the extraction path — `extract` takes
/// `&dyn ContextCarrier`, so a write would not compile — hence the
/// `unreachable!` rather than a silent drop that could mask a future refactor.
struct NoCredential<'a>(&'a crate::MessageHeaders);

impl ContextCarrier for NoCredential<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        if key.eq_ignore_ascii_case(AUTHORIZATION_HEADER) {
            None
        } else {
            self.0.get(key)
        }
    }

    fn set(&mut self, _key: &str, _value: String) {
        unreachable!("context extraction only reads a carrier")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::{context::secret_string, AuthorizationPolicy, CorrelationSource};

    // W3C ids are length-checked on parse (32/16 hex): short placeholder ids
    // are rejected, which silently drops the trace link. Discovered while
    // wiring these tests; the same lesson applies to the loopback fixtures.
    const TRACE: &str = "0af7651916cd43dd8448eb211c80319c";
    const SPAN: &str = "b7ad6b7169203331";
    fn traceparent() -> String {
        format!("00-{TRACE}-{SPAN}-01")
    }

    fn policy() -> PropagationPolicy {
        PropagationPolicy {
            headers: vec!["x-tenant-id".to_string()],
            authorization: AuthorizationPolicy {
                // deliberately enabled: the point is that enabling it cannot
                // put a credential on a message.
                enabled: true,
                allowed_hosts: vec!["*".to_string()],
            },
            ..Default::default()
        }
    }

    fn ctx_with_credential() -> RequestContext {
        RequestContext::builder()
            .correlation_id("evt-1")
            .trace(TRACE, SPAN)
            .authorization(secret_string("Bearer super-secret"))
            .attribute("x-tenant-id", "acme")
            .build()
    }

    #[test]
    fn publish_carries_ids_never_credentials() {
        let headers = publish_headers(&policy(), &ctx_with_credential());
        assert_eq!(headers.get("x-correlation-id"), Some("evt-1"));
        assert_eq!(headers.get("traceparent"), Some(traceparent().as_str()));
        assert_eq!(headers.get("x-tenant-id"), Some("acme"));
        // the D5 outbound rule, asserted against an allow-everything policy
        assert!(!headers.contains("authorization"));
        assert!(headers.iter().all(|(_, v)| !v.contains("super-secret")));
    }

    /// The non-obvious leak path: `context.propagation.headers` whitelists
    /// *attributes*, and core's `extract` copies an inbound header of a
    /// whitelisted name into attributes. Whitelisting `authorization` therefore
    /// turns the caller's credential into an ordinary propagating value — which
    /// on a fan-out topic means every consumer, and every replay for the
    /// topic's retention window, holds it. `publish_headers` must refuse that
    /// regardless of configuration.
    #[test]
    fn a_whitelisted_authorization_name_cannot_put_creds_on_a_message() {
        let hostile = PropagationPolicy {
            headers: vec![AUTHORIZATION_HEADER.to_string()],
            ..Default::default()
        };
        // exactly what an inbound request under that config produces
        let ctx = RequestContext::builder()
            .correlation_id("evt-2")
            .attribute(AUTHORIZATION_HEADER, "Bearer delegated-by-config")
            .authorization(secret_string("Bearer primary"))
            .build();

        let headers = publish_headers(&hostile, &ctx);
        assert!(
            !headers.contains(AUTHORIZATION_HEADER),
            "whitelisted or not: {headers:?}"
        );
        assert!(
            headers.iter().all(|(_, v)| !v.contains("Bearer")),
            "no credential-shaped value survives: {headers:?}"
        );

        // and a publish/consume round trip under that config stays clean
        let restored = consume_context(&hostile, &headers).unwrap();
        assert!(restored.security().authorization().is_none());
        assert_eq!(restored.correlation_id(), "evt-2");
    }

    #[test]
    fn consume_refuses_inbound_credentials() {
        // A hostile producer forged the header; extraction must not mint a
        // SecurityContext from it (the leak a naive binding would have).
        let mut headers = publish_headers(&policy(), &ctx_with_credential());
        headers.set("Authorization", "Bearer stolen-from-somewhere");
        headers.set("x-correlation-id", "forged-join");

        let restored = consume_context(&policy(), &headers).unwrap();
        assert!(
            restored.security().authorization().is_none(),
            "credentials never ride a message, inbound"
        );
        assert!(restored.security().expose_authorization().is_none());
        // legitimate metadata still lands
        assert_eq!(restored.correlation_id(), "forged-join");
        assert_eq!(restored.attributes().get("x-tenant-id"), Some("acme"));
    }

    #[test]
    fn policy_gates_still_apply_both_ways() {
        // correlation off ⇒ no id stamped, and a consumer mints its own
        let off = PropagationPolicy {
            correlation: rust_boot_core::CorrelationPolicy {
                enabled: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let headers = publish_headers(&off, &ctx_with_credential());
        assert!(!headers.contains("x-correlation-id"));
        let restored = consume_context(&off, &headers).unwrap();
        assert!(!restored.correlation_id().is_empty(), "minted, not empty");

        // trace off ⇒ no traceparent
        let notrace = PropagationPolicy {
            tracing: rust_boot_core::TracingPolicy { enabled: false },
            ..Default::default()
        };
        assert!(!publish_headers(&notrace, &ctx_with_credential()).contains("traceparent"));

        // tenant not whitelisted ⇒ it does not leak
        let strict = PropagationPolicy {
            headers: vec![],
            ..Default::default()
        };
        assert!(
            !publish_headers(&strict, &ctx_with_credential()).contains("x-tenant-id"),
            "whitelist is the only door (ADR-0012)"
        );
    }

    #[test]
    fn correlation_source_from_trace_id_is_honoured() {
        // ADR-0012's source switch applies to events too, because this is the
        // same propagator rather than an HTTP-specific reimplementation. With
        // `TraceId`, `header_name()` is `None`: nothing is stamped as a
        // correlation header — the W3C trace context *is* the join key, and the
        // consumer resolves correlation from it.
        let p = PropagationPolicy {
            correlation: rust_boot_core::CorrelationPolicy {
                source: CorrelationSource::TraceId,
                ..Default::default()
            },
            ..Default::default()
        };
        let headers = publish_headers(&p, &ctx_with_credential());
        assert_eq!(headers.get("traceparent"), Some(traceparent().as_str()));
        assert!(
            !headers.contains("x-correlation-id"),
            "trace-sourced correlation writes no header: {headers:?}"
        );

        let restored = consume_context(&p, &headers).unwrap();
        assert_eq!(
            restored.correlation_id(),
            TRACE,
            "the consumer joins on the trace id it received"
        );
    }

    #[tokio::test]
    async fn ambient_publish_and_absence_of_scope() {
        let rc = std::sync::Arc::new(ctx_with_credential());
        let stamped = rust_boot_core::with_context(std::sync::Arc::clone(&rc), async {
            publish_from_current(&policy())
        })
        .await;
        assert_eq!(stamped.get("x-correlation-id"), Some("evt-1"));

        // no ambient scope ⇒ empty headers, not a fabricated correlation
        let unscoped = publish_from_current(&policy());
        assert!(unscoped.is_empty(), "{unscoped:?}");
    }
}
