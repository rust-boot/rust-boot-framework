//! The outbound HTTP binding for the protocol-agnostic `ContextCarrier`
//! (ADR-0016: lives in the crates that already depend on `http`).
//!
//! Unlike web's inbound newtype (read-only, `set` is a no-op), this one
//! **writes**: injectors set correlation/trace/whitelisted/authorization
//! headers into the request's `HeaderMap`. Key lookup and value semantics
//! mirror `rust-boot-web::HeaderMapCarrier` deliberately — ADR-0016's
//! follow-up asks the two bindings to stay behaviorally identical, so this
//! crate duplicates web's carrier tests.

use http::header::{HeaderName, HeaderValue};
use http::HeaderMap;
use rust_boot_core::context::ContextCarrier;

/// Mutable view over an outbound request's headers.
pub struct HeaderMapCarrier<'a>(pub &'a mut HeaderMap);

impl ContextCarrier for HeaderMapCarrier<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        // Same runtime-key handling as the inbound binding: parse to
        // HeaderName (a `&str` is not `IntoHeaderName`); invalid names read
        // as "header absent".
        HeaderName::from_bytes(key.as_bytes())
            .ok()
            .and_then(|name| self.0.get(name))
            .and_then(|value| value.to_str().ok())
    }

    fn set(&mut self, key: &str, value: String) {
        // Invalid names/values are dropped rather than panicking: a
        // propagation id must never fail the whole request over one bad
        // header; the value is then simply absent downstream.
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(key.as_bytes()),
            HeaderValue::try_from(value),
        ) {
            self.0.insert(name, val);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_header_case_insensitively() {
        let mut map = HeaderMap::new();
        map.insert(
            HeaderName::from_static("x-correlation-id"),
            HeaderValue::from_static("abc"),
        );
        let carrier = HeaderMapCarrier(&mut map);
        assert_eq!(carrier.get("X-Correlation-Id"), Some("abc"));
        assert_eq!(carrier.get("x-correlation-id"), Some("abc"));
        assert_eq!(carrier.get("nope"), None);
        assert_eq!(carrier.get("not a header name!"), None);
    }

    #[test]
    fn set_writes_and_overwrites() {
        let mut map = HeaderMap::new();
        {
            HeaderMapCarrier(&mut map).set("x-correlation-id", "one".into());
            HeaderMapCarrier(&mut map).set("X-Correlation-Id", "two".into());
        }
        assert_eq!(map.get("x-correlation-id").unwrap(), "two");
    }

    #[test]
    fn invalid_names_and_values_are_dropped_not_panicked() {
        let mut map = HeaderMap::new();
        {
            let mut c = HeaderMapCarrier(&mut map);
            c.set("not a header name!", "value".into());
            c.set("x-ok", "bad\nvalue".into()); // CRLF not representable
        }
        assert!(map.is_empty());
    }

    #[test]
    fn inbound_and_outbound_get_semantics_agree() {
        // ADR-0016 follow-up: the two HeaderMap bindings must agree. Web's
        // inbound get parses HeaderName and maps to_str() failures to None —
        // identical here; assert on a non-UTF8 value to pin it.
        let mut map = HeaderMap::new();
        map.insert(
            HeaderName::from_static("x-bin"),
            HeaderValue::from_bytes(&[0xFF]).unwrap(),
        );
        let carrier = HeaderMapCarrier(&mut map);
        assert_eq!(
            carrier.get("x-bin"),
            None,
            "non-UTF8 reads as absent, like the inbound binding"
        );
    }
}
