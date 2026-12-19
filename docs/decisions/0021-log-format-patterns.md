# 0021. Config-driven log line formatting (log4j-style patterns over `tracing-subscriber`)

- **Status:** accepted (built 2026-12-18)
- **Date:** 2026-12-13
- **Amends:** ADR-0006 §5 (observability integrates; the log line format is configuration, not code), LLD-08 §1/§5.

## Context

Spring Boot teams tune log output through configuration, not code:

```yaml
# application.yml (Spring Boot)
logging:
  pattern:
    console: "%d{yyyy-MM-dd HH:mm:ss.SSS} %-5level [%thread] %logger - %msg%n"
```

rust-boot's analogue already exists as a strict config section:
`#[config(prefix = "observability")] ObservabilityConfig { service_name,
log_filter, json_logs, otlp_endpoint }`. But the fmt layer only ever selects
between the built-in formats (`full`, `compact`, `pretty`, `json`) via
`json_logs`; there is no way to say "I want `%-5l %t - %m%n`" without
recompiling.

Two facts shape the decision:

1. `tracing-subscriber` has **no pattern language**. Its extension seam is
   `FormatEvent` (a `fmt::layer().event_format(...)`), which can render any
   line shape from the event, the span scope, and the span-field registry.
2. Span fields are already where the useful context lives: `ContextLayer`
   records `trace_id`/`span_id` and the span carries `correlation_id`, so a
   `%X{trace_id}`-style token is the direct MDC analogue (logback's
   `%X{...}`).

A YAML-driven pattern also exposes a known wiring gap: the example binaries
(`web-demo`, `sample-rust-boot`) call `rust_boot_observability::init(...)`
with a hardcoded struct and never read the `observability:` section they
document in `application.yml`. Format configuration is only meaningful if the
binary binds it before installing the subscriber.

## Decision

### 1. Configuration shape

`ObservabilityConfig` grows two fields (kebab-case serde, strict section):

```rust
pub enum LogFormat { Full, Compact, Pretty, Json, Pattern } // default Full

pub log_format: Option<LogFormat>, // None = legacy: json_logs, else Full
pub log_pattern: String, // default "%d{ISO8601} %-5p %t - %m%n"; used only for Pattern
```

`json_logs` remains as a back-compat alias; `log_format` wins when both are set
(`resolved_log_format()` centralizes the precedence). `Option` is what makes
"was it set?" distinguishable from the `Full` default. `full` is the default,
so existing apps are unchanged.

### 2. Pattern language (log4j subset)

| Token | Meaning |
|---|---|
| `%d` / `%d{ISO8601}` | timestamp (subscriber timer) |
| `%p` / `%level`, `%-5p` | level, with padding |
| `%t` | target |
| `%m` / `%msg` | formatted message fields |
| `%n` | newline |
| `%s` / `%span` | current span name |
| `%X{field}` | span field by name (`trace_id`, `correlation_id`, …) |
| `%f`, `%L`, `%T` | file, line, thread name |

The pattern is parsed **once** at `init`; an unknown token is a startup error
(`ObservabilityError::BadPattern`), never a silently dropped segment.

### 3. Implementation

`rust-boot-observability/src/format.rs` (new) provides
`PatternFormat { segments }` implementing
`tracing_subscriber::fmt::FormatEvent`. `init_with` selects it when
`log_format = pattern`:

```rust
let fmt = match config.log_format {
    LogFormat::Pattern => Box::new(
        fmt::layer().event_format(PatternFormat::parse(&config.log_pattern)?),
    ),
    // full / compact / pretty / json as today
    // ...
};
```

### 4. Wiring examples to YAML

The example binaries bind the section before installing the pipeline:

```rust
let obs: ObservabilityConfig = config
    .extract_prefix("observability")
    .unwrap_or_default();
let _obs = rust_boot_observability::init(&obs)?;
```

## Alternatives considered

- **Keep only the built-in formats.** Rejected: format changes would require
  code changes and a rebuild, the exact thing log4j/logback configuration
  exists to avoid.
- **Bridge `tracing` into `log4rs` via `tracing-log`.** Rejected: two logging
  worlds share the process, span context (`trace_id`, `span_id`,
  `correlation_id`) is lost on the `log` side, and the OTel layer would no
  longer see one coherent span tree.
- **A full logback XML compatibility layer.** Rejected: appenders, filters,
  and rolling policies are a product of their own; the pattern line is the
  90% need and maps cleanly onto `FormatEvent`.
- **Interpret the pattern at runtime per event.** Rejected in favour of
  parse-once segments; a per-line parse is a hidden cost on the hot path.

## Consequences

**Easier:**

- Spring parity: `observability.log-pattern` in `application.yml` replaces a
  rebuild for a format tweak.
- Trace correlation in a fixed column via `%X{trace_id}` / `%X{correlation_id}`,
  without a separate MDC machinery.
- The pattern parser is small, pure, and unit-testable (padding, timers,
  unknown tokens).

**Harder / trade-offs:**

- rust-boot owns a small pattern parser: it must be tested and documented, and
  it will never be the full logback vocabulary.
- Strict config means the new keys must ship in the same release as the config
  binding, or every existing `observability:` section starts failing startup.
- Patterns are for humans; structured JSON remains the machine-readable
  option and the OTLP path is unaffected either way.
- The binary-side binding is a per-binary obligation (subscriber install is
  once per process; libraries must not install it).

## Related

- ADR-0006 §5 (observability integrates, does not duplicate).
- ADR-0012 (correlation fields available to `%X{...}`).
- ADR-0013 (redaction still governs what may appear in a pattern).
- HLD-03 §5.1, LLD-08 §6.

## Implementation note

Built 2026-12-18: `rust-boot-observability/src/format.rs` (`PatternFormat` +
`PatternError`), `LogFormat`/`log_format`/`log_pattern` in
`ObservabilityConfig`, `ObservabilityError::BadPattern`, `JsonFields` wired for
`%X{field}` (so `span.record` after creation is visible), and the example
binaries binding `observability.*` from `application.yml`. Tests: parser units,
scoped-subscriber render assertions, strict-config binding, and the
bad-pattern-before-install check in `pipeline_smoke`.
