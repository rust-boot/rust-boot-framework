//! Structured security audit events (LLD-08 event contract, LLD-09).
//!
//! One stable target ([`AUDIT_TARGET`]) and one event vocabulary, so an
//! operator can route or alert on audit lines without parsing prose. Every
//! event carries the request's correlation id and W3C trace id from the active
//! [`RequestContext`](rust_boot_core::context::RequestContext), so an audit
//! line joins the rest of the request logs.
//!
//! # What is never logged
//!
//! Credentials, cookies, session ids, tokens, and claim *values*. `reason` is a
//! stable machine code (see [`AuthError::code`](crate::AuthError::code)) and
//! `subject` is the authenticated subject identifier — the same discipline
//! ADR-0013 applies to error bodies.

use rust_boot_core::context::current_context;

use crate::AuthError;

/// The `tracing` target of every audit event.
pub const AUDIT_TARGET: &str = "rust_boot::security::audit";

/// The security event vocabulary. Serialized to `reason`-style kebab-case
/// names that are part of the log contract: rename = breaking change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AuditEvent {
    /// Authentication did not produce a principal (401).
    AuthenticationFailed,
    /// An authenticated principal lacked the required grant (403).
    AuthorizationDenied,
    /// The CSRF double-submit check rejected the request (403).
    CsrfRejected,
    /// A session was issued.
    SessionCreated,
    /// A session id was rotated (login over an existing session).
    SessionRotated,
    /// A session was deleted (logout).
    SessionDestroyed,
}

impl AuditEvent {
    /// The stable field value written as `event=…`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AuthenticationFailed => "authentication-failed",
            Self::AuthorizationDenied => "authorization-denied",
            Self::CsrfRejected => "csrf-rejected",
            Self::SessionCreated => "session-created",
            Self::SessionRotated => "session-rotated",
            Self::SessionDestroyed => "session-destroyed",
        }
    }
}

/// How the audited action ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AuditOutcome {
    /// The action succeeded (session issued/destroyed, …).
    Success,
    /// The action failed for an operational reason (store unavailable, …).
    Failure,
    /// The action was refused by a policy (401/403).
    Denied,
}

impl AuditOutcome {
    /// The stable field value written as `outcome=…`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Denied => "denied",
        }
    }
}

/// Emit one audit event.
///
/// All fields are flat and bounded: `event`, `outcome`, `reason`, `subject`,
/// `correlation_id`, `trace_id`. Pass `None` rather than an empty string when a
/// field does not apply; the field is then rendered as the empty value, never
/// omitted (stable field set per event).
pub fn emit(event: AuditEvent, outcome: AuditOutcome, reason: Option<&str>, subject: Option<&str>) {
    let ctx = current_context();
    let correlation_id = ctx.as_ref().map(|c| c.correlation_id()).unwrap_or("");
    let trace_id = ctx.as_ref().and_then(|c| c.trace_id()).unwrap_or("");
    let event = event.as_str();
    let outcome = outcome.as_str();
    let reason = reason.unwrap_or("");
    let subject = subject.unwrap_or("");
    // `tracing` needs a constant level, so the two levels are separate arms.
    if outcome == AuditOutcome::Success.as_str() {
        tracing::event!(
            target: AUDIT_TARGET,
            tracing::Level::INFO,
            event,
            outcome,
            reason,
            subject,
            correlation_id = %correlation_id,
            trace_id = %trace_id,
            "security audit"
        )
    } else {
        tracing::event!(
            target: AUDIT_TARGET,
            tracing::Level::WARN,
            event,
            outcome,
            reason,
            subject,
            correlation_id = %correlation_id,
            trace_id = %trace_id,
            "security audit"
        )
    }
}

/// Audit a 401 from an authenticator. No credential material is logged: the
/// reason is the typed error's stable code.
pub fn authentication_failed(error: &AuthError) {
    emit(
        AuditEvent::AuthenticationFailed,
        AuditOutcome::Failure,
        Some(error.code()),
        None,
    );
}

/// Audit a 403 from an authorization guard.
pub fn authorization_denied(reason: &str, subject: Option<&str>) {
    emit(
        AuditEvent::AuthorizationDenied,
        AuditOutcome::Denied,
        Some(reason),
        subject,
    );
}

/// Audit a CSRF rejection (always 403, never 401).
pub fn csrf_rejected(reason: &str) {
    emit(
        AuditEvent::CsrfRejected,
        AuditOutcome::Denied,
        Some(reason),
        None,
    );
}

/// Audit a successfully issued session.
pub fn session_created(subject: &str) {
    emit(
        AuditEvent::SessionCreated,
        AuditOutcome::Success,
        None,
        Some(subject),
    );
}

/// Audit a successfully rotated session (the old id is gone).
pub fn session_rotated(subject: &str) {
    emit(
        AuditEvent::SessionRotated,
        AuditOutcome::Success,
        None,
        Some(subject),
    );
}

/// Audit a successfully destroyed session.
pub fn session_destroyed() {
    emit(
        AuditEvent::SessionDestroyed,
        AuditOutcome::Success,
        None,
        None,
    );
}

/// Audit a session-store failure for a lifecycle operation.
pub fn session_store_failed(event: AuditEvent, reason: &str, subject: Option<&str>) {
    emit(event, AuditOutcome::Failure, Some(reason), subject);
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use rust_boot_core::context::{with_context, RequestContext};
    use tracing::field::{Field, Visit};
    use tracing::{Event, Subscriber};
    use tracing_subscriber::layer::{Context, Layer};
    use tracing_subscriber::prelude::*;
    use tracing_subscriber::registry::Registry;

    use super::*;

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<(String, String)>>>);

    impl<S: Subscriber> Layer<S> for Capture {
        fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
            let mut fields = Fields::default();
            event.record(&mut fields);
            self.0
                .lock()
                .unwrap()
                .push((event.metadata().target().to_owned(), fields.0));
        }
    }

    #[derive(Default)]
    struct Fields(String);

    impl Visit for Fields {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push_str(&format!("{}={} ", field.name(), value));
        }

        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push_str(&format!("{}={:?} ", field.name(), value));
        }
    }

    fn captured(f: impl FnOnce()) -> Vec<(String, String)> {
        let events = Capture::default();
        let subscriber = Registry::default().with(events.clone());
        tracing::subscriber::with_default(subscriber, f);
        let out = events.0.lock().unwrap().clone();
        out
    }

    fn context() -> RequestContext {
        RequestContext::builder()
            .correlation_id("corr-42")
            .trace("trace-1", "span-1")
            .authorization(rust_boot_core::context::secret_string(
                "Bearer super-secret-token",
            ))
            .build()
    }

    #[tokio::test]
    async fn emits_to_the_audit_target_with_context_ids() {
        let events = with_context(Arc::new(context()), async {
            captured(|| authentication_failed(&AuthError::Expired))
        })
        .await;
        assert_eq!(events.len(), 1);
        let (target, fields) = &events[0];
        assert_eq!(target, AUDIT_TARGET);
        assert!(fields.contains("event=authentication-failed"), "{fields}");
        assert!(fields.contains("outcome=failure"), "{fields}");
        assert!(fields.contains("reason=expired"), "{fields}");
        assert!(fields.contains("correlation_id=corr-42"), "{fields}");
        assert!(fields.contains("trace_id=trace-1"), "{fields}");
    }

    #[tokio::test]
    async fn never_renders_credential_material() {
        // The audit API only accepts codes and subjects, but the context holds
        // a bearer token: assert it cannot leak through field rendering.
        let events = with_context(Arc::new(context()), async {
            captured(|| authorization_denied("role", Some("alice")))
        })
        .await;
        let fields = &events[0].1;
        assert!(!fields.contains("super-secret-token"), "{fields}");
        assert!(fields.contains("subject=alice"), "{fields}");
        assert!(fields.contains("outcome=denied"), "{fields}");
    }

    #[test]
    fn session_lifecycle_events_have_stable_names() {
        let events = captured(|| {
            session_created("alice");
            session_rotated("alice");
            session_destroyed();
        });
        let rendered: Vec<String> = events.into_iter().map(|(_, f)| f).collect();
        assert!(rendered[0].contains("event=session-created"));
        assert!(rendered[1].contains("event=session-rotated"));
        assert!(rendered[2].contains("event=session-destroyed"));
        assert!(rendered.iter().all(|f| f.contains("outcome=success")));
    }

    #[test]
    fn missing_context_leaves_ids_empty() {
        let events = captured(|| csrf_rejected("token-mismatch"));
        let fields = &events[0].1;
        assert!(fields.contains("correlation_id="), "{fields}");
        assert!(fields.contains("reason=token-mismatch"), "{fields}");
    }
}
