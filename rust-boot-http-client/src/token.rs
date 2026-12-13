//! Token exchange vs. raw bearer forwarding (LLD-07 §4, HLD-04 §6).

use async_trait::async_trait;
use rust_boot_core::SecretString;

/// A token-exchange failure.
#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    /// The identity provider rejected the exchange grant.
    #[error("token exchange failed: {reason}")]
    Rejected { reason: String },
    /// Transport/config error surfacing as a string (keeps the trait
    /// object-safe and error-erasure light for implementers).
    #[error("token exchange error: {0}")]
    Other(String),
}

impl TokenError {
    /// Convenience for implementers.
    pub fn other(e: impl std::fmt::Display) -> Self {
        Self::Other(e.to_string())
    }
}

/// Exchange the incoming credential for one scoped to `audience`
/// (OAuth2 token exchange, RFC 8693 — the preferred credential path over
/// raw bearer forwarding, HLD-04 §6).
///
/// Implementers call the identity provider; the client hands them the raw
/// incoming `SecretString` **only** when `authorization.enabled` is set and
/// never logs it (ADR-0013). Because the exchanged token is minted for the
/// target `audience`, exchange mode does not require the target host to be
/// in `allowed_hosts` — the scoping replaces the allow-list (see LLD-07 §4).
#[async_trait]
pub trait TokenExchanger: Send + Sync + 'static {
    /// `audience` is the outbound request's target host.
    async fn exchange(
        &self,
        incoming: &SecretString,
        audience: &str,
    ) -> Result<SecretString, TokenError>;
}
