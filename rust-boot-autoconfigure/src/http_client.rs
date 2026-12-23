//! Default `BootHttpClient` registration for the `http-client` starter
//! (LLD-02 §2.1, increment-11 plan item 1; ADR-0026 extended it).
//!
//! The client is **sync-constructible**, so it is the honest flagship for
//! auto-configuration: if the app did not register its own (builder-time
//! leaf or later module), this module builds one whose propagation policy
//! comes from `context.propagation` (ADR-0012 values, `ContextConfig`) and
//! whose transport attributes come from `http-client.*` (ADR-0026) — the
//! Spring "auto-configured RestTemplate/WebClient bean" analogue, with
//! `@ConditionalOnMissingBean` back-off (an app client — custom policy,
//! token exchanger — always wins).
//!
//! `http-client.clients.<name>.*` additionally defines named clients. They
//! cannot be separate `BootHttpClient` beans (TypeId-only DI: a second one is
//! a duplicate-component error, ADR-0008), so they are registered as one
//! [`HttpClients`] registry component by a second module.

use std::collections::BTreeMap;
use std::sync::Arc;

use rust_boot_core::{
    condition, AutoConfigureModuleDescriptor, Config, ContextBuilder, ContextConfig, ContextError,
};
use rust_boot_http_client::{BootHttpClient, HttpClient, HttpClientSettings, HttpClients};

/// The `http-client.*` config subtree (bound as a component alongside the
/// autoconfigure module — the umbrella pattern). `None` fields defer to
/// reqwest defaults (ADR-0026).
///
/// The fields are duplicated from [`HttpClientSettings`] because serde does
/// not support `deny_unknown_fields` together with `#[serde(flatten)]`, and
/// `strict` typo detection is worth more than the duplication. The top level
/// is both the default client's settings and the base every named client
/// inherits.
#[rust_boot_core::config(prefix = "http-client", strict)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct HttpConfig {
    /// Transport defaults for every client (canonical shape, ADR-0026).
    /// Per-field values here override the legacy flat fields below.
    pub settings: HttpClientSettings,
    /// End-to-end request timeout in milliseconds (legacy flat spelling).
    pub timeout_ms: Option<u64>,
    /// Connection-establishment timeout in milliseconds.
    pub connect_timeout_ms: Option<u64>,
    /// Per-read timeout in milliseconds.
    pub read_timeout_ms: Option<u64>,
    /// Idle keep-alive socket cap in milliseconds.
    pub pool_idle_timeout_ms: Option<u64>,
    /// HTTP/2 keep-alive acknowledgement timeout in milliseconds.
    pub http2_keep_alive_timeout_ms: Option<u64>,
    /// Maximum idle connections per host.
    pub pool_max_idle_per_host: Option<usize>,
    /// `SO_KEEPALIVE` duration in milliseconds.
    pub tcp_keepalive_ms: Option<u64>,
    /// `SO_KEEPALIVE` probe interval in milliseconds.
    pub tcp_keepalive_interval_ms: Option<u64>,
    /// `SO_KEEPALIVE` probe retries.
    pub tcp_keepalive_retries: Option<u32>,
    /// `TCP_NODELAY` on sockets.
    pub tcp_nodelay: Option<bool>,
    /// HTTP/2 keep-alive ping interval in milliseconds.
    pub http2_keep_alive_interval_ms: Option<u64>,
    /// Whether HTTP/2 keep-alive applies while idle.
    pub http2_keep_alive_while_idle: Option<bool>,
    /// Protocol selection: `auto` (default), `http1`, `http2`.
    pub http_version: Option<rust_boot_http_client::HttpVersion>,
    /// Redirect cap; `0` disables redirects.
    pub max_redirects: Option<u32>,
    /// Whether reqwest sets `Referer` automatically.
    pub referer: Option<bool>,
    /// Optional User-Agent override.
    pub user_agent: Option<String>,
    /// Transport retries for idempotent requests (default 0 = off).
    pub max_retries: Option<u32>,
    /// First retry delay in milliseconds.
    pub retry_base_delay_ms: Option<u64>,
    /// Named clients; each inherits every unset transport field from the top
    /// level and carries its own base URL / TLS material.
    pub clients: BTreeMap<String, NamedClientConfig>,
}

/// One `http-client.clients.<name>` entry (ADR-0027).
///
/// `base-url` lets callers write `client.get("/api/messages")`. TLS material
/// is referenced by **file path only** (never inline PEM, never
/// `danger-accept-invalid-certs`): the files are read and parsed at startup, so
/// a missing or invalid certificate is a startup error.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NamedClientConfig {
    /// Base URL joined with relative request paths.
    #[serde(alias = "base-url")]
    pub base_url: Option<String>,
    /// PEM client certificate (mTLS), paired with `client-key`.
    #[serde(alias = "client-cert")]
    pub client_cert: Option<String>,
    /// PEM private key for `client-cert`.
    #[serde(alias = "client-key")]
    pub client_key: Option<String>,
    /// PEM CA certificate / trust anchor for the downstream server.
    #[serde(alias = "ca-cert")]
    pub ca_cert: Option<String>,
    /// Transport attributes, inheriting the top-level defaults.
    pub settings: HttpClientSettings,
}

impl HttpConfig {
    /// The effective defaults: the legacy flat fields as the base, with the
    /// nested `settings:` block overriding per field. Named clients inherit
    /// this result.
    #[must_use]
    pub fn default_settings(&self) -> HttpClientSettings {
        let flat = HttpClientSettings {
            timeout_ms: self.timeout_ms,
            connect_timeout_ms: self.connect_timeout_ms,
            read_timeout_ms: self.read_timeout_ms,
            pool_idle_timeout_ms: self.pool_idle_timeout_ms,
            http2_keep_alive_timeout_ms: self.http2_keep_alive_timeout_ms,
            pool_max_idle_per_host: self.pool_max_idle_per_host,
            tcp_keepalive_ms: self.tcp_keepalive_ms,
            tcp_keepalive_interval_ms: self.tcp_keepalive_interval_ms,
            tcp_keepalive_retries: self.tcp_keepalive_retries,
            tcp_nodelay: self.tcp_nodelay,
            http2_keep_alive_interval_ms: self.http2_keep_alive_interval_ms,
            http2_keep_alive_while_idle: self.http2_keep_alive_while_idle,
            http_version: self.http_version,
            max_redirects: self.max_redirects,
            referer: self.referer,
            user_agent: self.user_agent.clone(),
            max_retries: self.max_retries,
            retry_base_delay_ms: self.retry_base_delay_ms,
        };
        self.settings.merged_over(&flat)
    }
}

/// The propagation policy both modules build clients with.
fn propagation_policy(config: &Config) -> rust_boot_core::PropagationPolicy {
    config
        .extract_prefix::<ContextConfig>("context")
        .unwrap_or_default()
        .propagation
}

/// Bind `http-client.*`; a malformed section aborts startup (ADR-0014)
/// instead of silently reverting to defaults.
fn http_config(config: &Config) -> Result<HttpConfig, ContextError> {
    config
        .extract_prefix::<HttpConfig>("http-client")
        .map_err(|e| ContextError::Config {
            reason: e.to_string(),
        })
}

fn register_default_client(
    builder: &mut ContextBuilder,
    config: &Config,
) -> Result<(), ContextError> {
    // Read the same merged config the components will receive — the
    // ContextConfig component may or may not have been built yet (module
    // evaluation precedes assembly), so extract from source, not store.
    let propagation = propagation_policy(config);
    let http = http_config(config)?;

    let client = http
        .default_settings()
        .apply(BootHttpClient::builder().policy(propagation))
        .build();
    builder.add(Arc::new(client));
    Ok(())
}

fn read_tls_file(config: &Config, path: &str, what: &str) -> Result<Vec<u8>, ContextError> {
    // Relative paths in config values resolve beside application.yml, not the
    // process cwd (Config::dir); Docker passes absolute /certs paths.
    let candidate = std::path::Path::new(path);
    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        config.dir().join(candidate)
    };
    std::fs::read(&resolved).map_err(|e| ContextError::Config {
        reason: format!(
            "http-client: cannot read {what} `{}`: {e}",
            resolved.display()
        ),
    })
}

fn register_named_clients(
    builder: &mut ContextBuilder,
    config: &Config,
) -> Result<(), ContextError> {
    let propagation = propagation_policy(config);
    let http = http_config(config)?;
    if http.clients.is_empty() {
        return Ok(());
    }
    let defaults = http.default_settings();
    let mut clients = Vec::with_capacity(http.clients.len());
    for (name, entry) in &http.clients {
        let settings = entry.settings.merged_over(&defaults);
        let mut b = settings.apply(BootHttpClient::builder().policy(propagation.clone()));
        match (&entry.client_cert, &entry.client_key) {
            (Some(cert), Some(key)) => {
                let mut pem = read_tls_file(config, cert, "client certificate")?;
                pem.push(b'\n');
                pem.extend(read_tls_file(config, key, "client key")?);
                b = b.identity_pem(&pem).map_err(|e| ContextError::Config {
                    reason: format!("http-client.clients.{name}: {e}"),
                })?;
            }
            (None, None) => {}
            _ => {
                return Err(ContextError::Config {
                    reason: format!(
                    "http-client.clients.{name}: client-cert and client-key must be set together"
                ),
                })
            }
        }
        if let Some(ca) = &entry.ca_cert {
            let pem = read_tls_file(config, ca, "CA certificate")?;
            b = b
                .add_root_certificate_pem(&pem)
                .map_err(|e| ContextError::Config {
                    reason: format!("http-client.clients.{name}: {e}"),
                })?;
        }
        clients.push((
            name.clone(),
            HttpClient::new(entry.base_url.clone(), b.build()),
        ));
    }
    builder.add(Arc::new(HttpClients::new(clients)));
    Ok(())
}

/// Link-time anchor for this module's registration.
///
/// Section-based slice collection (`linkme`) only sees statics in object
/// files the linker actually loaded: a fully unreferenced rlib CGU can be
/// dropped, silently losing `HTTP_CLIENT_MODULE`. Consumers force the
/// load by referencing this function — the umbrella crate keeps a hidden
/// static for exactly that; direct consumers (tests, non-umbrella apps) do
/// `#[used] static A: fn() = rust_boot_autoconfigure::http_client_anchor;`
/// or simply call it. A linker-archive property of this pattern, not a
/// bug (recorded in LLD-02 §6 docs-sync).
pub fn http_client_anchor() {}

/// Static registration — the macro-free form of LLD-02 §2.1's
/// `#[auto_configure]` sugar (macro deferred, plan scope call). The
/// `crate =` redirect keeps linkme off this crate's dependency list,
/// mirroring exactly what `#[component]` emits (ADR-0007).
#[::rust_boot_core::__private::linkme::distributed_slice(::rust_boot_core::AUTOCONFIGURE_MODULES)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static HTTP_CLIENT_MODULE: &AutoConfigureModuleDescriptor = &AutoConfigureModuleDescriptor::new(
    "rust-boot:autoconfigure:http-client",
    &[condition::<BootHttpClient>()],
    &[],
    &[condition::<BootHttpClient>()],
    &["http-client"],
    200,
    register_default_client,
);

/// Named clients: one `HttpClients` registry instead of N `BootHttpClient`
/// beans (ADR-0008 forbids same-type multiples; ADR-0026 chooses the map).
///
/// `provides` is empty on purpose: the registry is registered only when at
/// least one named client is configured, and a descriptor cannot express
/// "maybe". No module consumes it as a capability today; the back-off check
/// still sees an app-registered registry through the known-type set.
#[::rust_boot_core::__private::linkme::distributed_slice(::rust_boot_core::AUTOCONFIGURE_MODULES)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static HTTP_CLIENT_NAMED_MODULE: &AutoConfigureModuleDescriptor =
    &AutoConfigureModuleDescriptor::new(
        "rust-boot:autoconfigure:http-client-named",
        &[],
        &[],
        &[condition::<HttpClients>()],
        &["http-client"],
        201,
        register_named_clients,
    );
