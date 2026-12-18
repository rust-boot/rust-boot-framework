//! Config-driven log line formatting: a small log4j-style pattern language
//! rendered as a [`FormatEvent`] (ADR-0021, LLD-08 §6).
//!
//! The pattern is parsed **once** at [`init`](crate::init()); an unknown token is
//! a startup error, never a silently dropped segment. Supported tokens:
//!
//! | Token | Meaning |
//! |---|---|
//! | `%d` / `%d{ISO8601}` | timestamp (wall-clock `SystemTime`; a layer timer is not reachable from `FormatEvent`) |
//! | `%p` / `%level` | level (padding: `%-5p` left, `%5p` right) |
//! | `%t` | target |
//! | `%m` / `%msg` | formatted message fields |
//! | `%n` | newline |
//! | `%s` / `%span` | current span name |
//! | `%X{field}` | span field by name (`trace_id`, `correlation_id`, …) |
//! | `%f`, `%L`, `%T` | file, line, thread name |
//! | `%%` | a literal `%` |
//!
//! `%X{field}` is the MDC analogue: it reads the fields the fmt layer stored on
//! the span (nearest span first, then its parents). The framework wires the
//! layer with [`JsonFields`](tracing_subscriber::fmt::format::JsonFields), so
//! fields recorded after span creation (`span.record("trace_id", …)`) are
//! merged and visible too; a plain `key=value` field string is also understood.

use std::fmt::{self, Write as _};

use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::{FormatEvent, FormatFields, Writer};
use tracing_subscriber::fmt::time::{FormatTime, SystemTime};
use tracing_subscriber::fmt::{FmtContext, FormattedFields};
use tracing_subscriber::registry::LookupSpan;

/// Longest-match conversion vocabulary, ordered longest first so `%level`
/// wins over `%l`-style prefixes and `%msg` over `%m`.
const TOKENS: &[&str] = &[
    "level", "span", "msg", "p", "m", "s", "t", "n", "f", "L", "T", "X", "d",
];

/// Padding modifier: `%-5p` is `left_align = true, width = 5`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Pad {
    left_align: bool,
    width: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Literal(String),
    Timestamp(Pad),
    Level(Pad),
    Target(Pad),
    Message(Pad),
    Newline(Pad),
    SpanName(Pad),
    SpanField(String, Pad),
    File(Pad),
    Line(Pad),
    ThreadName(Pad),
}

/// A startup error from [`PatternFormat::parse`]: the pattern is malformed or
/// names a token outside the supported subset. Carries the byte offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternError {
    pattern: String,
    offset: usize,
    detail: String,
}

impl PatternError {
    fn new(pattern: &str, offset: usize, detail: impl Into<String>) -> Self {
        Self {
            pattern: pattern.to_owned(),
            offset,
            detail: detail.into(),
        }
    }

    /// Byte offset into the pattern where the problem starts.
    pub fn offset(&self) -> usize {
        self.offset
    }
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid log pattern at byte {}: {} (pattern {:?})",
            self.offset, self.detail, self.pattern
        )
    }
}

impl std::error::Error for PatternError {}

/// A parse-once log4j-subset pattern. Use with
/// `fmt::layer().event_format(...)`: the field formatter should be
/// `JsonFields` for `%X{field}` to see every recorded span field.
#[derive(Debug, Clone)]
pub struct PatternFormat {
    segments: Vec<Segment>,
    timer: SystemTime,
}

impl PatternFormat {
    /// Parse `pattern` into segments. Unknown tokens, unbalanced `{}` and
    /// unsupported date formats are errors (ADR-0021: never a silent drop).
    pub fn parse(pattern: &str) -> Result<Self, PatternError> {
        let mut segments = Vec::new();
        let mut literal = String::new();
        let mut i = 0;

        while i < pattern.len() {
            let ch = pattern[i..]
                .chars()
                .next()
                .expect("index is on a char boundary");
            if ch != '%' {
                literal.push(ch);
                i += ch.len_utf8();
                continue;
            }

            let token_offset = i;
            i += 1;

            // `%%` is a literal percent, not a conversion.
            if pattern[i..].starts_with('%') {
                literal.push('%');
                i += 1;
                continue;
            }

            let mut pad = Pad::default();
            if pattern[i..].starts_with('-') {
                pad.left_align = true;
                i += 1;
            }
            let digits_start = i;
            while pattern[i..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
            {
                i += 1;
            }
            if i > digits_start {
                pad.width = pattern[digits_start..i]
                    .parse()
                    .expect("only ASCII digits were consumed");
            }

            let rest = &pattern[i..];
            let Some(token) = TOKENS.iter().copied().find(|t| rest.starts_with(t)) else {
                let word: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphabetic())
                    .collect();
                let found = if word.is_empty() {
                    "expected a conversion character".to_owned()
                } else {
                    format!("unknown token '%{word}'")
                };
                return Err(PatternError::new(pattern, token_offset, found));
            };
            i += token.len();

            if !literal.is_empty() {
                segments.push(Segment::Literal(std::mem::take(&mut literal)));
            }

            let segment = match token {
                "d" => {
                    if pattern[i..].starts_with('{') {
                        let spec = take_braced(pattern, &mut i, token_offset)?;
                        if !spec.eq_ignore_ascii_case("ISO8601") {
                            return Err(PatternError::new(
                                pattern,
                                token_offset,
                                format!(
                                    "unsupported date format '{spec}' (only ISO8601 is supported)"
                                ),
                            ));
                        }
                    }
                    Segment::Timestamp(pad)
                }
                "p" | "level" => Segment::Level(pad),
                "m" | "msg" => Segment::Message(pad),
                "s" | "span" => Segment::SpanName(pad),
                "t" => Segment::Target(pad),
                "n" => Segment::Newline(pad),
                "f" => Segment::File(pad),
                "L" => Segment::Line(pad),
                "T" => Segment::ThreadName(pad),
                "X" => {
                    if !pattern[i..].starts_with('{') {
                        return Err(PatternError::new(
                            pattern,
                            token_offset,
                            "%X requires a span field name: %X{field}",
                        ));
                    }
                    let field = take_braced(pattern, &mut i, token_offset)?;
                    if field.is_empty() {
                        return Err(PatternError::new(
                            pattern,
                            token_offset,
                            "%X{} needs a field name",
                        ));
                    }
                    Segment::SpanField(field, pad)
                }
                _ => unreachable!("TOKENS only contains handled conversions"),
            };
            segments.push(segment);
        }

        if !literal.is_empty() {
            segments.push(Segment::Literal(literal));
        }
        Ok(Self {
            segments,
            timer: SystemTime,
        })
    }

    fn write_segment<S, N>(
        &self,
        segment: &Segment,
        ctx: &FmtContext<'_, S, N>,
        event: &Event<'_>,
        writer: &mut Writer<'_>,
    ) -> fmt::Result
    where
        S: Subscriber + for<'lookup> LookupSpan<'lookup>,
        N: for<'writer> FormatFields<'writer> + 'static,
    {
        match segment {
            Segment::Literal(text) => writer.write_str(text),
            Segment::Timestamp(pad) => {
                let mut buf = String::new();
                self.timer.format_time(&mut Writer::new(&mut buf))?;
                write_padded(writer, *pad, &buf)
            }
            Segment::Level(pad) => {
                write_padded(writer, *pad, &event.metadata().level().to_string())
            }
            Segment::Target(pad) => write_padded(writer, *pad, event.metadata().target()),
            Segment::Message(pad) => {
                let mut buf = String::new();
                event.record(&mut MessageVisitor {
                    out: &mut buf,
                    empty: true,
                });
                write_padded(writer, *pad, &buf)
            }
            Segment::Newline(pad) => write_padded(writer, *pad, "\n"),
            Segment::SpanName(pad) => {
                let name = ctx
                    .lookup_current()
                    .map(|span| span.name().to_owned())
                    .unwrap_or_default();
                write_padded(writer, *pad, &name)
            }
            Segment::SpanField(field, pad) => {
                let value = span_field::<S, N>(ctx, field).unwrap_or_default();
                write_padded(writer, *pad, &value)
            }
            Segment::File(pad) => write_padded(writer, *pad, event.metadata().file().unwrap_or("")),
            Segment::Line(pad) => {
                let line = event
                    .metadata()
                    .line()
                    .map(|line| line.to_string())
                    .unwrap_or_default();
                write_padded(writer, *pad, &line)
            }
            Segment::ThreadName(pad) => {
                let thread = std::thread::current();
                write_padded(writer, *pad, thread.name().unwrap_or("unnamed"))
            }
        }
    }
}

impl<S, N> FormatEvent<S, N> for PatternFormat
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
    N: for<'writer> FormatFields<'writer> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        for segment in &self.segments {
            self.write_segment(segment, ctx, event, &mut writer)?;
        }
        Ok(())
    }
}

/// Consume `{...}` starting at `*i` (which must point at `{`) and return the
/// trimmed contents. Leaves `*i` after the closing `}`.
fn take_braced(pattern: &str, i: &mut usize, offset: usize) -> Result<String, PatternError> {
    debug_assert!(pattern[*i..].starts_with('{'));
    *i += 1;
    let end = pattern[*i..]
        .find('}')
        .ok_or_else(|| PatternError::new(pattern, offset, "unterminated '{'"))?;
    let value = pattern[*i..*i + end].trim().to_owned();
    *i += end + 1;
    Ok(value)
}

fn write_padded(writer: &mut Writer<'_>, pad: Pad, text: &str) -> fmt::Result {
    let len = text.chars().count();
    if pad.width <= len {
        return writer.write_str(text);
    }
    let fill = pad.width - len;
    if pad.left_align {
        writer.write_str(text)?;
        for _ in 0..fill {
            writer.write_char(' ')?;
        }
    } else {
        for _ in 0..fill {
            writer.write_char(' ')?;
        }
        writer.write_str(text)?;
    }
    Ok(())
}

/// The nearest span (leaf first, then parents) carrying `name`.
fn span_field<S, N>(ctx: &FmtContext<'_, S, N>, name: &str) -> Option<String>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
    N: for<'writer> FormatFields<'writer> + 'static,
{
    let scope = ctx.event_scope()?;
    for span in scope {
        let extensions = span.extensions();
        let Some(fields) = extensions.get::<FormattedFields<N>>() else {
            continue;
        };
        if let Some(value) = lookup_field(&fields.fields, name) {
            return Some(value);
        }
    }
    None
}

/// Read one field out of a span's stored field string. `JsonFields` stores a
/// JSON object (merged on `span.record`); the default formatter stores
/// `key=value` pairs.
fn lookup_field(fields: &str, name: &str) -> Option<String> {
    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str(fields) {
        if let Some(value) = map.get(name) {
            return Some(match value {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            });
        }
    }
    fields.split_whitespace().find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| value.to_owned())
    })
}

/// `%m`: the event's fields in the default human shape (`message`, then
/// `field=value`), independent of the span field formatter.
struct MessageVisitor<'a> {
    out: &'a mut String,
    empty: bool,
}

impl tracing::field::Visit for MessageVisitor<'_> {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.record_debug(field, &format_args!("{value}"));
        } else {
            self.record_debug(field, &value);
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        if self.empty {
            self.empty = false;
        } else {
            self.out.push(' ');
        }
        let name = field.name();
        if name == "message" {
            let _ = write!(self.out, "{value:?}");
        } else {
            let _ = write!(self.out, "{name}={value:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::fmt::format::JsonFields;
    use tracing_subscriber::layer::SubscriberExt;

    fn parsed(pattern: &str) -> Vec<Segment> {
        PatternFormat::parse(pattern)
            .expect("pattern parses")
            .segments
    }

    #[test]
    fn parses_literals_and_tokens() {
        assert_eq!(
            parsed("[%-5p] %X{trace_id} - %m%n"),
            vec![
                Segment::Literal("[".into()),
                Segment::Level(Pad {
                    left_align: true,
                    width: 5
                }),
                Segment::Literal("] ".into()),
                Segment::SpanField("trace_id".into(), Pad::default()),
                Segment::Literal(" - ".into()),
                Segment::Message(Pad::default()),
                Segment::Newline(Pad::default()),
            ]
        );
    }

    #[test]
    fn parses_long_and_short_names() {
        for pattern in ["%p", "%level", "%-5level"] {
            assert!(matches!(parsed(pattern).as_slice(), [Segment::Level(_)]));
        }
        assert!(matches!(parsed("%msg").as_slice(), [Segment::Message(_)]));
        assert!(matches!(parsed("%span").as_slice(), [Segment::SpanName(_)]));
        assert!(matches!(
            parsed("%d{ISO8601}").as_slice(),
            [Segment::Timestamp(_)]
        ));
        assert!(matches!(parsed("%d").as_slice(), [Segment::Timestamp(_)]));
        assert_eq!(parsed("%%n"), vec![Segment::Literal("%n".into())]);
    }

    #[test]
    fn unknown_and_malformed_tokens_are_errors() {
        for pattern in ["%q", "%d{yyyy-MM-dd}", "%X", "%X{}", "%{", "trailing %"] {
            assert!(
                PatternFormat::parse(pattern).is_err(),
                "{pattern:?} must fail startup, not render silently"
            );
        }
        let err = PatternFormat::parse("ok %q").unwrap_err();
        assert_eq!(err.offset(), 3);
        assert!(err.to_string().contains("unknown token '%q'"));
    }

    #[test]
    fn right_and_left_padding() {
        let mut out = String::new();
        let mut writer = Writer::new(&mut out);
        write_padded(
            &mut writer,
            Pad {
                left_align: true,
                width: 5,
            },
            "INFO",
        )
        .unwrap();
        write_padded(
            &mut writer,
            Pad {
                left_align: false,
                width: 5,
            },
            "WARN",
        )
        .unwrap();
        assert_eq!(out, "INFO  WARN");
    }

    /// Capture the rendered lines of a scoped subscriber (never the global
    /// one) so the `FormatEvent` path is exercised end to end.
    fn render(pattern: &str, f: impl FnOnce()) -> String {
        #[derive(Clone)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl io::Write for Buf {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let buf = Arc::new(Mutex::new(Vec::new()));
        let make = {
            let buf = Arc::clone(&buf);
            move || Buf(Arc::clone(&buf))
        };
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .event_format(PatternFormat::parse(pattern).unwrap())
                .fmt_fields(JsonFields::new())
                .with_writer(make)
                .with_ansi(false),
        );
        tracing::subscriber::with_default(subscriber, f);
        let bytes = buf.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn renders_level_span_field_and_message() {
        let line = render("%-5p %s %X{trace_id} %m%n", || {
            let span = tracing::info_span!(
                "http_request",
                correlation_id = "corr-1",
                trace_id = tracing::field::Empty
            );
            let _entered = span.enter();
            span.record("trace_id", "abc123");
            tracing::info!(status = 200, "hello");
        });
        assert_eq!(line, "INFO  http_request abc123 hello status=200\n");
    }

    #[test]
    fn missing_span_field_renders_empty() {
        let line = render("[%X{nope}]%m%n", || tracing::info!("plain"));
        assert_eq!(line, "[]plain\n");
    }

    #[test]
    fn timestamp_is_iso8601_shaped() {
        let line = render("%d{ISO8601}%n", || tracing::info!("ignored"));
        // SystemTime renders RFC3339 (`YYYY-MM-DDTHH:MM:SS…Z`), an ISO8601 profile.
        assert!(line.starts_with("20"), "unexpected timestamp: {line:?}");
        assert!(line.contains('T'), "unexpected timestamp: {line:?}");
        assert!(
            line.trim_end().ends_with('Z'),
            "unexpected timestamp: {line:?}"
        );
    }
}
