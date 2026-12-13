//! The two downstream calls.
//!
//! * `downstream-jwt` — plain HTTP, re-validates the relayed JWT.
//! * `downstream-mtls` — HTTPS with mutual TLS (client identity from the demo
//!   PKI in `certs/`), re-validates the relayed JWT too.
//!
//! Both requests are built by the framework's [`DefaultPropagator`] from the
//! ambient [`rust_boot_core::RequestContext`] established by the web layer: correlation id,
//! W3C `traceparent`, and whitelisted attributes according to
//! `context.propagation.*`. The caller's bearer is just one more propagated
//! value, injected only when the policy enables it **and** the downstream host
//! is allow-listed. Dropping a host (or `enabled: false`) stops the credential
//! relay with no code change.
//!
//! reqwest is used directly instead of `BootHttpClient` because the mTLS
//! client needs its own TLS identity; the propagation pipeline is the same.

use std::fs;
use std::time::Duration;

use anyhow::Context as _;
use axum::http::HeaderMap;
use reqwest::{Certificate, Client, Identity};
use rust_boot_core::{current_context, ContextPropagator, DefaultPropagator, PropagationPolicy};
use rust_boot_http_client::HeaderMapCarrier;
use rust_boot_web::AppError;
use serde_json::Value;

use crate::config::{resolve_path, DownstreamConfig};

pub struct Downstreams {
    jwt: Client,
    jwt_base_url: String,
    mtls: Client,
    mtls_base_url: String,
    /// The bound `context.propagation` policy, shared with the web layer.
    propagation: PropagationPolicy,
}

impl Downstreams {
    /// Build both clients once at startup.
    ///
    /// # Errors
    /// When a certificate/key file cannot be read, is not valid PEM, or the
    /// reqwest client cannot be constructed.
    pub fn new(config: &DownstreamConfig, propagation: PropagationPolicy) -> anyhow::Result<Self> {
        let jwt = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .context("build downstream-jwt client")?;

        let cert_path = resolve_path(&config.mtls.client_cert);
        let key_path = resolve_path(&config.mtls.client_key);
        let ca_path = resolve_path(&config.mtls.ca_cert);

        // rustls wants the certificate and key in one PEM passed to Identity;
        // the demo PKI already produces exactly those two files.
        let mut identity_pem =
            fs::read(&cert_path).with_context(|| format!("read {}", cert_path.display()))?;
        identity_pem.push(b'\n');
        identity_pem.extend_from_slice(
            &fs::read(&key_path).with_context(|| format!("read {}", key_path.display()))?,
        );
        let identity = Identity::from_pem(&identity_pem).context("parse mTLS client identity")?;
        let ca = Certificate::from_pem(
            &fs::read(&ca_path).with_context(|| format!("read {}", ca_path.display()))?,
        )
        .context("parse demo CA certificate")?;

        let mtls = Client::builder()
            // The workspace's reqwest has both TLS backends; the PEM identity
            // built above is a rustls identity, so select rustls explicitly.
            .use_rustls_tls()
            .identity(identity)
            .add_root_certificate(ca)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .context("build downstream-mtls client")?;

        Ok(Self {
            jwt,
            jwt_base_url: config.jwt.base_url.clone(),
            mtls,
            mtls_base_url: config.mtls.base_url.clone(),
            propagation,
        })
    }

    /// GET `/api/messages` from the plain-HTTP mock.
    ///
    /// # Errors
    /// Any transport, non-2xx, or decode failure becomes a 502 `AppError`,
    /// matching the Spring `DownstreamException` handler.
    pub async fn jwt_messages(&self) -> Result<Value, AppError> {
        get_messages(
            &self.jwt,
            &self.jwt_base_url,
            "downstream-jwt",
            &self.propagation,
        )
        .await
    }

    /// GET `/api/messages` from the mTLS mock.
    ///
    /// # Errors
    /// Any transport, TLS, non-2xx, or decode failure becomes a 502
    /// `AppError`.
    pub async fn mtls_messages(&self) -> Result<Value, AppError> {
        get_messages(
            &self.mtls,
            &self.mtls_base_url,
            "downstream-mtls",
            &self.propagation,
        )
        .await
    }
}

/// Inject the ambient request context into an outbound request.
///
/// `DefaultPropagator::inject` writes correlation, trace, and whitelisted
/// attributes but never a credential (its documented invariant), so the
/// bearer is added separately, only after the host check.
fn inject_context(headers: &mut HeaderMap, base_url: &str, policy: &PropagationPolicy) {
    let Some(context) = current_context() else {
        return;
    };
    let propagator = DefaultPropagator::with_policy(policy.clone());
    let mut carrier = HeaderMapCarrier(headers);

    propagator.inject(&context, &mut carrier);
    let host = url_host(base_url);
    if propagator.allows_authorization_to(&host) {
        propagator.inject_authorization(&context, &mut carrier);
    } else {
        tracing::debug!(
            host = %host,
            "bearer relay suppressed by context.propagation.authorization"
        );
    }
}

/// Host part of an absolute URL (`scheme://host[:port]/path`), without userinfo.
fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or(rest);
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: `[::1]:8080` → `[::1]`
        if let Some((addr, _)) = rest.split_once(']') {
            return format!("[{addr}]");
        }
        return authority.to_owned();
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host.to_owned(),
        _ => authority.to_owned(),
    }
}

async fn get_messages(
    client: &Client,
    base_url: &str,
    label: &str,
    policy: &PropagationPolicy,
) -> Result<Value, AppError> {
    let url = format!("{}/api/messages", base_url.trim_end_matches('/'));
    tracing::info!(downstream = label, url = %url, "calling downstream");
    let mut request = client.get(url).build().map_err(|e| {
        tracing::error!(downstream = label, error = %e, "downstream request build failed");
        AppError::Upstream {
            reason: format!("{label} call failed: {e}"),
        }
    })?;
    inject_context(request.headers_mut(), base_url, policy);

    let response = client.execute(request).await.map_err(|e| {
        tracing::error!(downstream = label, error = %e, "downstream call failed");
        AppError::Upstream {
            reason: format!("{label} call failed: {e}"),
        }
    })?;
    if !response.status().is_success() {
        let status = response.status();
        tracing::error!(
            downstream = label,
            status = status.as_u16(),
            "downstream returned non-2xx"
        );
        return Err(AppError::Upstream {
            reason: format!("{label} call failed: HTTP {status}"),
        });
    }
    response.json::<Value>().await.map_err(|e| {
        tracing::error!(downstream = label, error = %e, "downstream returned invalid JSON");
        AppError::Upstream {
            reason: format!("{label} call failed: invalid JSON: {e}"),
        }
    })
}
