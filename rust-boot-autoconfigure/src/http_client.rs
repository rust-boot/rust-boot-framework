//! Default `BootHttpClient` registration for the `http-client` starter
//! (LLD-02 §2.1, increment-11 plan item 1).
//!
//! The client is **sync-constructible**, so it is the honest flagship for
//! auto-configuration: if the app did not register its own (builder-time
//! leaf or later module), this module builds one whose propagation policy
//! comes from `context.propagation` (ADR-0012 values, `ContextConfig`) and
//! whose timeouts/retries come from `http-client.*` — the Spring
//! "auto-configured RestTemplate/WebClient bean" analogue, with
//! `@ConditionalOnMissingBean` back-off (an app client — custom policy,
//! token exchanger — always wins).

use std::sync::Arc;
use std::time::Duration;

use rust_boot_core::{
    condition, AutoConfigureModuleDescriptor, Config, ContextBuilder, ContextConfig, ContextError,
};
use rust_boot_http_client::BootHttpClient;

/// The `http-client.*` config subtree (bound as a component alongside the
/// autoconfigure module — the umbrella pattern). `None` fields defer to
/// reqwest defaults.
#[rust_boot_core::config(prefix = "http-client", strict)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct HttpConfig {
    /// End-to-end request timeout in milliseconds.
    pub timeout_ms: Option<u64>,
    /// Connection-establishment timeout in milliseconds.
    pub connect_timeout_ms: Option<u64>,
    /// Transport retries for idempotent requests (default 0 = off).
    pub max_retries: Option<u32>,
    /// Optional User-Agent override.
    pub user_agent: Option<String>,
}

fn register_default_client(
    builder: &mut ContextBuilder,
    config: &Config,
) -> Result<(), ContextError> {
    // Read the same merged config the components will receive — the
    // ContextConfig component may or may not have been built yet (module
    // evaluation precedes assembly), so extract from source, not store.
    let propagation = config
        .extract_prefix::<ContextConfig>("context")
        .unwrap_or_default()
        .propagation;
    let http = config
        .extract_prefix::<HttpConfig>("http-client")
        .unwrap_or_default();

    let mut b = BootHttpClient::builder().policy(propagation);
    if let Some(ms) = http.timeout_ms {
        b = b.timeout(Duration::from_millis(ms));
    }
    if let Some(ms) = http.connect_timeout_ms {
        b = b.connect_timeout(Duration::from_millis(ms));
    }
    if let Some(n) = http.max_retries {
        b = b.max_retries(n);
    }
    if let Some(ua) = http.user_agent {
        b = b.user_agent(ua);
    }
    builder.add(Arc::new(b.build()));
    Ok(())
}

/// Link-time anchor for this module's registration.
///
/// Section-based slice collection (`linkme`) only sees statics in object
/// files the linker actually loaded: a fully unreferenced rlib CGU can be
/// dropped, silently losing `HTTP_CLIENT_MODULE`. Consumers force the
/// load by referencing this function — the umbrella crate keeps a hidden
/// static for exactly that; direct consumers (tests, non-umbrella apps)
/// do `#[used] static A: fn() = rust_boot_autoconfigure::http_client_anchor;`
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
