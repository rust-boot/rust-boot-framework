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

/// A TLS material path in `http-client.clients.<name>`: either a literal file
/// path or `{ secret-ref: "name" }` to be resolved through `rust-boot-secrets`.
///
/// Only the locator (a secret name) enters configuration; the resolved path
/// lives in `SecretManager`. Resolving a `secret-ref` requires the async
/// `resolve_tls_secret_refs` helper and an application-registered
/// `HttpClients` registry (ADR-0030).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsPath {
    /// A path taken directly from configuration.
    Literal(String),
    /// A secret name to resolve through `SecretManager`.
    SecretRef(String),
}

impl TlsPath {
    /// The literal path, if this is [`TlsPath::Literal`].
    #[must_use]
    pub fn literal(&self) -> Option<&str> {
        match self {
            Self::Literal(path) => Some(path),
            Self::SecretRef(_) => None,
        }
    }

    /// The secret name, if this is [`TlsPath::SecretRef`].
    #[must_use]
    pub fn secret_ref(&self) -> Option<&str> {
        match self {
            Self::Literal(_) => None,
            Self::SecretRef(name) => Some(name),
        }
    }
}

impl<'de> serde::Deserialize<'de> for TlsPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Literal(String),
            Ref(SecretRefRepr),
        }

        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SecretRefRepr {
            #[serde(rename = "secret-ref", alias = "secret_ref")]
            secret_ref: String,
        }

        match Repr::deserialize(deserializer)? {
            Repr::Literal(path) => Ok(Self::Literal(path)),
            Repr::Ref(repr) => {
                if repr.secret_ref.trim().is_empty() {
                    return Err(serde::de::Error::custom("secret-ref must not be empty"));
                }
                Ok(Self::SecretRef(repr.secret_ref))
            }
        }
    }
}

/// One `http-client.clients.<name>` entry (ADR-0027).
///
/// `base-url` lets callers write `client.get("/api/messages")`. TLS material
/// is referenced by **file path only** (never inline PEM, never
/// `danger-accept-invalid-certs`): the files are read and parsed at startup, so
/// a missing or invalid certificate is a startup error. A TLS path may also be
/// written as `{ secret-ref: "name" }` and resolved through `rust-boot-secrets`
/// before the registry is built.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NamedClientConfig {
    /// Base URL joined with relative request paths.
    #[serde(alias = "base-url")]
    pub base_url: Option<String>,
    /// PEM client certificate (mTLS), paired with `client-key`.
    #[serde(alias = "client-cert")]
    pub client_cert: Option<TlsPath>,
    /// PEM private key for `client-cert`.
    #[serde(alias = "client-key")]
    pub client_key: Option<TlsPath>,
    /// PEM CA certificate / trust anchor for the downstream server.
    #[serde(alias = "ca-cert")]
    pub ca_cert: Option<TlsPath>,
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

/// TLS material file paths for one named client, resolved outside ordinary
/// configuration (for example from `rust-boot-secrets`). Fields override the
/// matching `http-client.clients.<name>.*` values field-by-field.
#[derive(Debug, Clone, Default)]
pub struct NamedClientTlsPaths {
    /// PEM client certificate path.
    pub client_cert: Option<String>,
    /// PEM private key path.
    pub client_key: Option<String>,
    /// PEM CA certificate path.
    pub ca_cert: Option<String>,
}

/// Resolve every `{ secret-ref: "…" }` TLS path in `http-client.clients.*`
/// through `secrets`, returning the override map [`build_named_clients`]
/// expects (feature `secrets`).
///
/// A plain string path stays in config and is not looked up. Resolved secret
/// values are trimmed and are never logged.
#[cfg(feature = "secrets")]
pub async fn resolve_tls_secret_refs(
    config: &Config,
    secrets: &dyn rust_boot_secrets::SecretManager,
) -> Result<BTreeMap<String, NamedClientTlsPaths>, ContextError> {
    let http = http_config(config)?;
    let mut overrides = BTreeMap::new();
    for (name, entry) in &http.clients {
        let mut paths = NamedClientTlsPaths::default();
        let mut any = false;
        if let Some(TlsPath::SecretRef(secret_name)) = &entry.client_cert {
            paths.client_cert = Some(resolve_secret_path(secrets, secret_name).await?);
            any = true;
        }
        if let Some(TlsPath::SecretRef(secret_name)) = &entry.client_key {
            paths.client_key = Some(resolve_secret_path(secrets, secret_name).await?);
            any = true;
        }
        if let Some(TlsPath::SecretRef(secret_name)) = &entry.ca_cert {
            paths.ca_cert = Some(resolve_secret_path(secrets, secret_name).await?);
            any = true;
        }
        if any {
            overrides.insert(name.clone(), paths);
        }
    }
    Ok(overrides)
}

#[cfg(feature = "secrets")]
async fn resolve_secret_path(
    secrets: &dyn rust_boot_secrets::SecretManager,
    secret_name: &str,
) -> Result<String, ContextError> {
    let value = secrets
        .require(&rust_boot_secrets::SecretRef::new(secret_name))
        .await
        .map_err(|e| ContextError::Config {
            reason: format!("http-client: secret `{secret_name}`: {e}"),
        })?;
    use rust_boot_secrets::ExposeSecret;
    Ok(value.expose_secret().trim().to_string())
}

/// Resolve one TLS path from either an explicit override, a literal config
/// value, or refuse an unresolved `{ secret-ref: … }`.
fn resolve_tls_path(
    client_name: &str,
    field: &str,
    override_path: Option<&str>,
    configured: Option<&TlsPath>,
) -> Result<Option<String>, ContextError> {
    if let Some(path) = override_path {
        return Ok(Some(path.to_string()));
    }
    match configured {
        None => Ok(None),
        Some(TlsPath::Literal(path)) => Ok(Some(path.clone())),
        Some(TlsPath::SecretRef(secret_name)) => Err(ContextError::Config {
            reason: format!(
                "http-client.clients.{client_name}.{field} refers to secret `{secret_name}`; \
                 resolve it with resolve_tls_secret_refs (rust-boot-secrets) and register the \
                 resulting HttpClients, or let an application-managed HttpClients replace the \
                 default registry"
            ),
        }),
    }
}

/// Build the named [`HttpClients`] registry from `http-client.clients.*`,
/// substituting the TLS file paths in `tls_overrides` for matching client
/// names. Returns `Ok(None)` when no named clients are configured.
///
/// Auto-configuration calls this with an empty override map. An application
/// that needs TLS paths from a runtime source (for example `rust-boot-secrets`)
/// resolves them first with [`resolve_tls_secret_refs`], calls this helper, and
/// registers the returned registry as a concrete leaf — which makes the
/// `http-client-named` auto-configuration module back off (ADR-0019/ADR-0030).
pub fn build_named_clients(
    config: &Config,
    tls_overrides: &BTreeMap<String, NamedClientTlsPaths>,
) -> Result<Option<HttpClients>, ContextError> {
    let propagation = propagation_policy(config);
    let http = http_config(config)?;
    if http.clients.is_empty() {
        return Ok(None);
    }
    let defaults = http.default_settings();
    let mut clients = Vec::with_capacity(http.clients.len());
    for (name, entry) in &http.clients {
        let override_paths = tls_overrides.get(name);
        let client_cert = resolve_tls_path(
            name,
            "client-cert",
            override_paths.and_then(|p| p.client_cert.as_deref()),
            entry.client_cert.as_ref(),
        )?;
        let client_key = resolve_tls_path(
            name,
            "client-key",
            override_paths.and_then(|p| p.client_key.as_deref()),
            entry.client_key.as_ref(),
        )?;
        let ca_cert = resolve_tls_path(
            name,
            "ca-cert",
            override_paths.and_then(|p| p.ca_cert.as_deref()),
            entry.ca_cert.as_ref(),
        )?;

        let settings = entry.settings.merged_over(&defaults);
        let mut b = settings.apply(BootHttpClient::builder().policy(propagation.clone()));
        match (client_cert.as_deref(), client_key.as_deref()) {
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
        if let Some(ca) = ca_cert.as_deref() {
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
    Ok(Some(HttpClients::new(clients)))
}

fn register_named_clients(
    builder: &mut ContextBuilder,
    config: &Config,
) -> Result<(), ContextError> {
    if let Some(clients) = build_named_clients(config, &BTreeMap::new())? {
        builder.add(Arc::new(clients));
    }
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
#[allow(unsafe_code)]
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
#[allow(unsafe_code)]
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
