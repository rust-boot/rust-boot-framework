//! The inbound HTTP binding for the protocol-agnostic `ContextCarrier`
//! (ADR-0016: core has no `http` dependency — this adapter lives in the web
//! crate). Keys are looked up case-insensitively per the HTTP spec.

use axum::http::{HeaderMap, HeaderName};
use rust_boot_core::context::ContextCarrier;

/// Read-only inbound view over an `axum`/`http` `HeaderMap`.
///
/// `set` is a no-op by design: inbound extraction never mutates request
/// headers (outbound injection is the http-client's `HeaderMap` binding).
pub struct HeaderMapCarrier<'a>(pub &'a HeaderMap);

impl ContextCarrier for HeaderMapCarrier<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        // A runtime `&str` is not `IntoHeaderName` (only `&'static str` is), so
        // parse to `HeaderName` — invalid names simply mean "header absent".
        HeaderName::from_bytes(key.as_bytes())
            .ok()
            .and_then(|name| self.0.get(name))
            .and_then(|value| value.to_str().ok())
    }

    fn set(&mut self, _key: &str, _value: String) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderName as H, HeaderValue};

    #[test]
    fn reads_header_case_insensitively() {
        let mut map = HeaderMap::new();
        map.insert(
            H::from_static("x-correlation-id"),
            HeaderValue::from_static("abc"),
        );
        let carrier = HeaderMapCarrier(&map);
        assert_eq!(carrier.get("X-Correlation-Id"), Some("abc"));
        assert_eq!(carrier.get("x-correlation-id"), Some("abc"));
        // absent + invalid names → None, never panic
        assert_eq!(carrier.get("nope"), None);
        assert_eq!(carrier.get("not a header name!"), None);
    }

    #[test]
    fn set_is_noop_for_inbound() {
        let map = HeaderMap::new();
        {
            // The carrier holds a shared reference; `set` is a no-op by design.
            let mut carrier = HeaderMapCarrier(&map);
            carrier.set("x-anything", "value".into());
        }
        assert!(map.is_empty());
    }
}
