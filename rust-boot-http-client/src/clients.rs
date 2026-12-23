//! `HttpClients` and `HttpClient` — the configured-client registry
//! (ADR-0026, ADR-0027).
//!
//! The DI registry is TypeId-keyed (ADR-0008): two `BootHttpClient` leaves
//! would be a duplicate-component startup error, and named/qualified beans do
//! not exist. Named clients are therefore **one component** holding a map,
//! looked up by name:
//!
//! ```ignore
//! let clients = ctx.get::<HttpClients>().expect("registry registered");
//! let payments = clients.get("payments").expect("payments client configured");
//! let resp = payments.get("/v1/charge").send().await?;
//! ```
//!
//! A [`HttpClient`] pairs a [`BootHttpClient`] with an optional base URL, so a
//! downstream is a path (`/api/messages`), not a hand-plumbed client + URL.

use std::collections::BTreeMap;

use crate::{BootHttpClient, Outbound};

/// One configured downstream client: transport + optional base URL.
#[derive(Clone)]
pub struct HttpClient {
    base_url: Option<String>,
    client: BootHttpClient,
}

impl HttpClient {
    /// Pair a built client with an optional base URL.
    #[must_use]
    pub fn new(base_url: Option<String>, client: BootHttpClient) -> Self {
        Self { base_url, client }
    }

    /// The configured base URL, if any.
    #[must_use]
    pub fn base_url(&self) -> Option<&str> {
        self.base_url.as_deref()
    }

    /// The underlying framework client (propagation applies on send).
    #[must_use]
    pub fn client(&self) -> &BootHttpClient {
        &self.client
    }

    /// Resolve `path` against the base URL: absolute URLs pass through, a
    /// relative path is joined to the base (single slash), and with no base
    /// URL the path is used as written (reqwest then rejects a relative one).
    #[must_use]
    pub fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            return path.to_owned();
        }
        match &self.base_url {
            Some(base) => format!(
                "{}/{}",
                base.trim_end_matches('/'),
                path.trim_start_matches('/')
            ),
            None => path.to_owned(),
        }
    }

    pub fn get(&self, path: &str) -> Outbound<'_> {
        self.client.get(self.url(path))
    }
    pub fn post(&self, path: &str) -> Outbound<'_> {
        self.client.post(self.url(path))
    }
    pub fn put(&self, path: &str) -> Outbound<'_> {
        self.client.put(self.url(path))
    }
    pub fn patch(&self, path: &str) -> Outbound<'_> {
        self.client.patch(self.url(path))
    }
    pub fn delete(&self, path: &str) -> Outbound<'_> {
        self.client.delete(self.url(path))
    }
    pub fn head(&self, path: &str) -> Outbound<'_> {
        self.client.head(self.url(path))
    }
}

/// Named outbound clients, registered as one DI component.
///
/// `BTreeMap` (not `HashMap`) keeps iteration deterministic for diagnostics
/// and tests.
#[derive(Clone, Default)]
pub struct HttpClients {
    inner: BTreeMap<String, HttpClient>,
}

impl HttpClients {
    /// Build from `(name, client)` pairs; a later duplicate name wins.
    #[must_use]
    pub fn new(clients: impl IntoIterator<Item = (String, HttpClient)>) -> Self {
        Self {
            inner: clients.into_iter().collect(),
        }
    }

    /// Look a client up by its configured name (a handle is cheap to clone).
    #[must_use]
    pub fn get(&self, name: &str) -> Option<HttpClient> {
        self.inner.get(name).cloned()
    }

    /// Configured names, sorted.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.inner.keys().map(String::as_str)
    }

    /// `(name, client)` pairs, sorted by name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &HttpClient)> {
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

    fn client(base: Option<&str>) -> HttpClient {
        HttpClient::new(base.map(str::to_owned), BootHttpClient::new())
    }

    #[test]
    fn registry_lookup_and_iteration_are_deterministic() {
        let clients = HttpClients::new([
            (
                "inventory".to_owned(),
                client(Some("http://inventory:8080")),
            ),
            ("payments".to_owned(), client(Some("http://payments:8080"))),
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

    #[test]
    fn url_join_handles_absolute_relative_and_base_less_paths() {
        let with_base = client(Some("http://payments:8080/"));
        assert_eq!(
            with_base.url("/v1/charge"),
            "http://payments:8080/v1/charge"
        );
        assert_eq!(with_base.url("v1/charge"), "http://payments:8080/v1/charge");
        assert_eq!(
            with_base.url("https://other.example/x"),
            "https://other.example/x"
        );
        let no_base = client(None);
        assert_eq!(no_base.url("/v1"), "/v1");
    }
}
