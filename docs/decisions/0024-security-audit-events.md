# 0024. Structured security audit events

- **Status:** accepted
- **Date:** 2026-12-22
- **Builds on:** ADR-0020 (`AuthError`/`Principal`), ADR-0022 (session lifecycle and CSRF).
- **Uses:** ADR-0006 (request context carries correlation/trace ids), ADR-0013 (secret discipline), ADR-0021 (`tracing` is the logging substrate).

## Context

Security-relevant outcomes were only visible as HTTP status codes: a 401, a 403, a rejected
CSRF token, a session created or destroyed. Operators investigating an incident had to infer
*why* from access logs, and every app would invent its own log lines with ad-hoc fields
(`"auth failed: {err}"`), which are unstable, hard to alert on, and prone to printing the
credential that caused the failure.

What is needed is a small, stable **audit contract**: one target, one event vocabulary, fixed
field names, machine-readable reasons, and the request's correlation/trace ids so an audit
line joins the rest of the request logs. It must be impossible by construction to put a
token, cookie, session id, or claim value into it.

## Decision

### 1. One target and one event vocabulary

```rust
pub const AUDIT_TARGET: &str = "rust_boot::security::audit";
```

Note the two names: the **module** is `rust_boot_security::audit`; the **tracing target** is
`rust_boot::security::audit` (stable, kebab-free, filterable with
`RUST_LOG=rust_boot::security::audit=info`).

`AuditEvent` (non-exhaustive, `as_str` is the wire value):

| Variant | Wire value | Meaning |
|---|---|---|
| `AuthenticationFailed` | `authentication-failed` | no principal produced (401) |
| `AuthorizationDenied` | `authorization-denied` | principal lacks the grant (403) |
| `CsrfRejected` | `csrf-rejected` | double-submit check failed (403) |
| `SessionCreated` | `session-created` | session issued |
| `SessionRotated` | `session-rotated` | session id rotated at login |
| `SessionDestroyed` | `session-destroyed` | session deleted at logout |

`AuditOutcome`: `success`, `failure` (operational error), `denied` (policy refusal).

Renaming a variant or wire value is a breaking change to the observability contract.

### 2. Fixed flat fields, ids from the request context

Every event carries exactly:

```
event, outcome, reason, subject, correlation_id, trace_id
```

- `correlation_id` / `trace_id` come from the active `RequestContext` (empty when outside a
  request scope).
- `reason` is a stable machine code (`AuthError::code()`, `SessionError::code()`, or a
  literal such as `missing-token`, `missing-header`, `token-mismatch`, `role`, `authority`).
- `subject` is the authenticated subject identifier when known, empty otherwise.
- Fields that do not apply are rendered empty rather than omitted, so consumers can rely on
  the field set.

### 3. Redaction is by construction

The audit API accepts only event/outcome enums and `&str` codes/subjects. There is no
parameter for a credential, cookie, session id, token, or claim value, and the emitted
context ids are not secrets. `AuthError` and `SessionError` expose `code()` rather than
message text, so backend errors (which may embed SQL or values) are never copied into an
audit line.

### 4. Levels

`INFO` for successful lifecycle events, `WARN` for failures and denials. The target, not the
level, is the routing key: an operator can forward `rust_boot::security::audit` to a SIEM
independently of the rest of the logs.

### 5. Wired at the enforcement boundaries

| Boundary | Event(s) |
|---|---|
| `middleware::require_authenticated` | `authentication-failed` (reason = `AuthError::code()`) |
| `pre_authorize::authorize` | `authentication-failed` (missing principal), `authorization-denied` (kind = `authenticated`/`role`/`authority`) |
| `extractors::RequireAnyRole` | `authentication-failed` (401), `authorization-denied` (403) |
| `csrf::require_csrf` | `csrf-rejected` (`missing-token`/`missing-header`/`token-mismatch`) |
| `SessionManager::{create, rotate, destroy}` | `session-created`, `session-rotated`, `session-destroyed`; store errors emit the same event with `outcome=failure` |

Audit emission lives at the HTTP/guard boundary, not inside every `Authenticator`: a direct
call to `JwtAuthenticator::authenticate` is a library use, not a request outcome. Apps that
call an authenticator outside the provided middleware can call `audit::*` themselves.

### 6. `tracing` is the sink; no separate audit subsystem

Events are ordinary `tracing` events. With no subscriber installed they are no-ops (the
`tracing` contract); with the framework's observability init they go through the configured
formatter and filter. No file sink, rotation, or SIEM client is part of the framework.

## Alternatives considered

- **Formatted log strings (`warn!("auth failed: {e}")`).** Rejected: unstable field order,
  unparseable, and easy to interpolate a token or backend message.
- **Include the session id in lifecycle events.** Rejected: the id is bearer-equivalent
  (ADR-0022 §2). The subject plus correlation id is enough to investigate.
- **Log every successful authentication.** Rejected: high volume, low signal. Successful
  *lifecycle* changes (create/rotate/destroy) are the interesting success events.
- **A dedicated `AuditSink` trait / separate crate.** Deferred: `tracing` already provides
  filtering and fan-out, and a second abstraction would have to be wired through every
  boundary. Revisit if an app needs guaranteed-delivery audit (then a sink is a real ADR).
- **Emit inside authenticators.** Rejected: duplicates middleware events and audits
  non-request library calls.
- **Include role/claim values.** Rejected: grants can be sensitive and are not needed to
  correlate; the subject is the identifier.

## Consequences

**Easier:**
- Alerts can key on `target` + `event` + `reason` without parsing prose.
- Incident timelines join access logs through `correlation_id`/`trace_id`.
- New authenticators get auditing for free when mounted behind the standard middleware.
- Tests can capture events with a scoped subscriber and assert the contract.

**Harder / trade-offs:**
- The field set and wire values are now a compatibility surface.
- Every 401/403 path should be audited; a new guard that forgets `audit::*` is an easy miss
  (review checklist: guard ⇒ event).
- `tracing` filtering can drop audit events like any other log line; guaranteed delivery is
  explicitly out of scope.
- `subject` is PII-adjacent (an identifier): it is included only where an operator needs to
  attribute the event, and never together with claim values.

**Normative rules (do not regress):**
1. No credential, cookie, session id, token, or claim value ever enters an audit field.
2. Wire values (`event`, `outcome`, `reason`) are stable contract; rename = breaking change.
3. Correlation/trace ids come from `RequestContext`, never minted by the audit module.
4. 401 paths emit `authentication-failed`; 403 paths emit `authorization-denied` or
   `csrf-rejected`; lifecycle successes emit their session event.
5. Audit is not authorization: emitting (or failing to emit) never changes the response.

## Related

- ADR-0020: `AuthError` is the reason vocabulary for authentication failures.
- ADR-0022: session lifecycle and CSRF decisions being audited.
- ADR-0006: `RequestContext` correlation/trace ids.
- ADR-0013: secret discipline (redaction by type, not by hope).
- ADR-0021: `tracing` as the logging substrate.
- LLD-08 (event contract), LLD-09 (security), HLD-03 §5.

## Implementation note (2026-12-22)

Shipped in `rust-boot-security`:

- `src/audit.rs` — `AUDIT_TARGET`, `AuditEvent`, `AuditOutcome`, `emit`, and the typed helpers
  (`authentication_failed`, `authorization_denied`, `csrf_rejected`, `session_created`,
  `session_rotated`, `session_destroyed`, `session_store_failed`).
- `src/authn.rs` / `src/session.rs` — `AuthError::code()` / `SessionError::code()`.
- Wiring in `middleware.rs`, `pre_authorize.rs` (`Requirement::kind`), `extractors.rs`,
  `csrf.rs`, `session.rs`.
- Tests: unit contract tests in `src/audit.rs` (target, fields, context ids, no credential
  rendering) and integration wiring tests in `tests/audit.rs` (401 middleware, session
  lifecycle) using a scoped capturing subscriber.
