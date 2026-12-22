//! `HttpClients` — the named-client registry (ADR-0026 §3).
//!
//! The DI registry is TypeId-keyed (ADR-0008): two `BootHttpClient` leaves
//! would be a duplicate-component startup error, and named/qualified beans do
//! not exist. Named clients are therefore **one component** holding a map,
//! looked up by name:
//!
//! ```ignore
//! let clients = ctx.get::<HttpClients>().expect("registry registered");
//! let payments = clients.get("payments").expect("payments client configured");
//! ```

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::BootHttpClient;

/// Named outbound clients, registered as one DI component.
///
/// `BTreeMap` (not `HashMap`) keeps iteration deterministic for diagnostics
/// and tests.
#[derive(Clone, Default)]
pub struct HttpClients {
    inner: BTreeMap<String, Arc<BootHttpClient>>,
}

impl HttpClients {
    /// Build from `(name, client)` pairs; a later duplicate name wins.
    #[must_use]
    pub fn new(clients: impl IntoIterator<Item = (String, Arc<BootHttpClient>)>) -> Self {
        Self {
            inner: clients.into_iter().collect(),
        }
    }

    /// Look a client up by its configured name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<BootHttpClient>> {
        self.inner.get(name).cloned()
    }

    /// Configured names, sorted.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.inner.keys().map(String::as_str)
    }

    /// `(name, client)` pairs, sorted by name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Arc<BootHttpClient>)> {
        self.inner.iter().map(|(k, v)| (k.as_str(), v))
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }
}

// BootHttpClient has no Debug (reqwest::Client's is opaque); names are the
// useful diagnostic, and a client is never downcast or inspected (ADR-0008).
impl std::fmt::Debug for HttpClients {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpClients")
            .field("names", &self.inner.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lookup_and_iteration_are_deterministic() {
        let clients = HttpClients::new([
            ("inventory".to_owned(), Arc::new(BootHttpClient::new())),
            ("payments".to_owned(), Arc::new(BootHttpClient::new())),
        ]);
        assert_eq!(clients.len(), 2);
        assert!(!clients.is_empty());
        assert!(clients.get("payments").is_some());
        assert!(clients.get("missing").is_none());
        assert_eq!(
            clients.names().collect::<Vec<_>>(),
            vec!["inventory", "payments"]
        );
        assert!(format!("{clients:?}").contains("payments"));
    }

    #[test]
    fn empty_registry_is_empty() {
        let clients = HttpClients::default();
        assert!(clients.is_empty());
        assert_eq!(clients.len(), 0);
        assert!(clients.names().next().is_none());
    }
}
