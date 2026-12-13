//! The message-header carrier (ADR-0006 §6: "core exposes the
//! protocol-independent carrier contract so HTTP and Kafka share it").

use std::collections::BTreeMap;

use rust_boot_core::ContextCarrier;

/// An owned message header map — the [`ContextCarrier`] a broker adapter
/// translates to and from its wire form.
///
/// ## Key canonicalisation
///
/// Keys are stored lowercased and looked up case-insensitively. That is a
/// deliberate HTTP inheritance: the identifiers we propagate
/// (`x-correlation-id`, `traceparent`, whitelisted attribute names) are HTTP
/// header names, and producers that obtained them from an inbound request may
/// have any casing (`X-Correlation-Id` from a browser, `x-correlation-id` from
/// a client lib). Case-sensitive matching would silently drop correlation at
/// the seam — the least visible possible failure. Kafka itself treats header
/// keys case-insensitively too, so no broker fidelity is lost.
///
/// Values are kept verbatim (a correlation id or `traceparent` is
/// case-sensitive).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct MessageHeaders {
    map: BTreeMap<String, String>,
}

impl MessageHeaders {
    /// An empty header set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Read a header, case-insensitively.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(&canonical(key)).map(String::as_str)
    }

    /// Write a header (overwrites any casing of the same key).
    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.map.insert(canonical(key), value.into());
    }

    /// Whether `key` is present (case-insensitive).
    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Remove a header, returning its value.
    pub fn remove(&mut self, key: &str) -> Option<String> {
        self.map.remove(&canonical(key))
    }

    /// Iterate `(canonical key, value)` pairs, sorted by key (deterministic,
    /// so a snapshot test of published headers is stable).
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.map.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The wire form every broker can express: a list of `(key, value)` pairs
    /// (Kafka records allow repeated keys; ours are unique by construction).
    #[must_use]
    pub fn to_pairs(&self) -> Vec<(String, String)> {
        self.map
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Build from a transport's header list, canonicalising keys.
    #[must_use]
    pub fn from_pairs<I>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut me = Self::new();
        for (k, v) in pairs {
            me.set(&k, v);
        }
        me
    }
}

impl MessageHeaders {
    /// Copy every entry from `other` into `self` (last write wins per
    /// canonical key) — the publish-side composition seam a transport uses to
    /// stamp propagation headers onto an envelope it was handed.
    pub fn merge(&mut self, other: &Self) {
        for (k, v) in other.iter() {
            self.set(k, v.to_string());
        }
    }
}

/// Shared-readonly access for the propagator contract. `set` is the only
/// mutation, so a `&mut MessageHeaders` is exactly a `&mut dyn ContextCarrier`.
impl ContextCarrier for MessageHeaders {
    fn get(&self, key: &str) -> Option<&str> {
        MessageHeaders::get(self, key)
    }

    fn set(&mut self, key: &str, value: String) {
        MessageHeaders::set(self, key, value);
    }
}

fn canonical(key: &str) -> String {
    key.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_case_insensitive_values_are_not() {
        let mut h = MessageHeaders::new();
        h.set("X-Correlation-Id", "AbC123");
        assert_eq!(h.get("x-correlation-id"), Some("AbC123"));
        assert_eq!(h.get("X-CORRELATION-ID"), Some("AbC123"));
        assert_eq!(h.len(), 1, "one logical key");
        // rewriting a differently-cased key replaces rather than duplicates
        h.set("x-correlation-id", "next");
        assert_eq!(h.len(), 1);
        assert_eq!(h.get("x-correlation-id"), Some("next"));
    }

    #[test]
    fn carrier_trait_sees_the_same_map() {
        let mut h = MessageHeaders::new();
        {
            let carrier: &mut dyn ContextCarrier = &mut h;
            carrier.set("TRACEPARENT", "00-t-s-01".to_string());
            assert_eq!(carrier.get("traceparent"), Some("00-t-s-01"));
        }
        assert_eq!(h.get("traceparent"), Some("00-t-s-01"));
    }

    #[test]
    fn wire_round_trip_is_lossless() {
        let mut h = MessageHeaders::new();
        h.set("x-tenant-id", "acme");
        h.set("traceparent", "00-aaaa-bbbb-01");
        let back = MessageHeaders::from_pairs(h.to_pairs());
        assert_eq!(back, h);
    }

    #[test]
    fn iteration_is_key_sorted() {
        let mut h = MessageHeaders::new();
        h.set("z-last", "1");
        h.set("a-first", "2");
        let keys: Vec<&str> = h.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["a-first", "z-last"]);
    }

    #[test]
    fn serde_round_trip_as_a_flat_object() {
        let mut h = MessageHeaders::new();
        h.set("x-correlation-id", "c");
        let json = serde_json::to_string(&h).unwrap();
        assert_eq!(json, r#"{"x-correlation-id":"c"}"#);
        let back: MessageHeaders = serde_json::from_str(&json).unwrap();
        assert_eq!(back.get("x-correlation-id"), Some("c"));
    }
}
