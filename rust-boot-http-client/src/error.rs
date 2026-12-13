//! Error mapping for the outbound client (LLD-07 §1, HLD-04 §6).
//!
//! Transport-level failures only — HTTP 4xx/5xx are `Ok(Response)`, matching
//! reqwest semantics (increment 7 plan S6): status handling and `problem+json`
//! mapping belong at the app edge (`AppError::Upstream`), not in the client.

/// A failed outbound request at the transport layer.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The request could not be built (invalid URL/header).
    #[error("invalid request: {0}")]
    Invalid(String),

    /// The request exceeded the client or call timeout.
    #[error("request timed out")]
    Timeout,

    /// The TCP/TLS connection could not be established.
    #[error("connect error: {message}")]
    Connect { message: String },

    /// Token exchange failed; the request was **not** sent (fail-closed,
    /// LLD-07 §4 — no partial credentials on the wire).
    #[error("token exchange failed: {message}")]
    TokenExchange { message: String },

    /// Any other reqwest failure (body, decode, …). The message never
    /// contains header values (ADR-0013).
    #[error(transparent)]
    Other(reqwest::Error),
}

/// Classification: timeout/connect get dedicated variants (retry +
/// `AppError::Upstream` mapping keys off them); everything else is
/// transparent.
impl From<reqwest::Error> for ClientError {
    fn from(e: reqwest::Error) -> Self {
        if e.is_timeout() {
            Self::Timeout
        } else if e.is_connect() {
            Self::Connect {
                message: e.to_string(),
            }
        } else {
            Self::Other(e)
        }
    }
}
