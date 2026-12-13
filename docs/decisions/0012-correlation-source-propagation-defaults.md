# 0012. Configurable correlation source + propagation defaults

- **Status:** accepted
- **Date:** 2026-11-21

## Context

The request-correlation identifier must be usable by developers in different styles:
some standardize on `x-request-id`, some on `x-correlation-id`, some collapse
correlation into the OpenTelemetry trace id. Hardcoding one header forces the
framework's choice on every team. The correlation identifier must also flow into logs
and downstream calls (ADR-0006), so its *source* and the *propagation defaults* are
one coupled decision.

## Decision

**The correlation identifier's source is configurable via an enum; observability
metadata propagates by default, everything sensitive is opt-in.**

### 1. Correlation source (configurable)

```yaml
context:
  correlation:
    source: correlation-id   # request-id | correlation-id | trace-id
    echo: true               # echo the id back in the response
    max-length: 128          # cap the incoming id (log safety)
```

| `source` | Behavior | Fallback when absent |
|---|---|---|
| `correlation-id` (default) | read `x-correlation-id` header | generate UUIDv4 |
| `request-id` | read `x-request-id` header | generate UUIDv4 |
| `trace-id` | use the active OpenTelemetry trace id (from W3C `traceparent`) | none — trace id always exists |

- `trace-id` collapses correlation into the trace id: a legitimate choice, but it ties
  correlation to the tracing subsystem, so it is opt-in, not default.
- Header sources are case-insensitive; the incoming value is length-capped (`max-length`)
  before being used or echoed, to prevent log injection/bloat.
- The resolved id is stored in `RequestContext.metadata.correlation_id` and attached to
  every request span/log (ADR-0006).

### 2. Propagation defaults (secure by default)

```yaml
context:
  propagation:
    tracing:      { enabled: true }   # W3C traceparent/tracestate always propagate
    correlation:  { enabled: true }   # the resolved correlation id propagates
    headers:      []                  # arbitrary-header whitelist EMPTY by default
    authorization: { enabled: false, allowed-hosts: [] }   # opt-in; no hosts = no forwarding
    cookies: never                    # hard rule, not configurable
```

- **Trace + correlation on by default** — non-sensitive, and the whole point of the
  mechanism.
- **Arbitrary headers empty** — nothing else leaks unless explicitly listed.
- **Authorization off + empty allow-list** — enabling `authorization.enabled: true`
  still forwards nothing until a host is listed (defense in depth, ADR-0006 §4).
- **Cookies never** — hard rule.

## Consequences

**Easier:**
- One config enum covers all common correlation conventions; no framework-mandated header.
- Secure defaults mean a misconfigured app leaks nothing (auth/cookies/headers are off).

**Harder / trade-offs:**
- `trace-id` source couples correlation to tracing; documented as an opt-in trade-off
  (loses the "stable across retries/multiple traces" property of a client-set header).
- Correlation source must be resolved consistently in the middleware (incoming) and the
  HTTP client (outgoing) so they agree on which header/id to use.

**Risks / follow-ups:**
- Validate the enum at config parse time; reject unknown `source` values at startup.
- Confirm the `max-length` cap and echo behavior in the LLD (`lld/07`, `lld/08`).

## Related

- Implements ADR-0006's correlation and propagation requirements.
- Resolves open questions #6 and #8 in `hld/04-context-propagation.md`.
- **Implementation note (Increment 11, 2026-11-28):** the shipped config
  surface binds one `ContextConfig` struct
  (`#[config(prefix = "context")]` in core) whose single field nests the
  whole policy: the §1 sketch's `context.correlation.*` lives at
  `context.propagation.correlation.*` (the correlation policy is *part of*
  the propagation policy type, one tree — no duplicate identity). Defaults
  match §1/§2 exactly (correlation-id source, max-length 128, echo on,
  auth off + empty allow-list, cookies structurally never). Auto-wired
  into web's propagator by `build_root_router` since increment 11.
- Supersedes: none.
