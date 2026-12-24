//! The secret boundary error type (ADR-0030, LLD-11 §2.3).

/// Everything a secret operation can fail with.
///
/// `Send + Sync` so it can cross `.await` points and live in an application's
/// own error enum. Messages carry secret **names** and locators only, never
/// secret values.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    /// The secret is absent (or was marked required and the source did not
    /// return it).
    #[error("secret `{name}` not found")]
    NotFound {
        /// Secret name from the reference.
        name: String,
    },

    /// The stored value is not valid UTF-8 and the v1 API only returns text.
    #[error("secret `{name}` is not valid UTF-8")]
    NotUtf8 {
        /// Secret name from the reference.
        name: String,
    },

    /// The reference is malformed (for example an empty name).
    #[error("invalid secret reference: {reason}")]
    InvalidRef {
        /// What is wrong with the reference.
        reason: String,
    },

    /// Configuration or feature availability is wrong.
    #[error("secret configuration error: {message}")]
    Config {
        /// Human-readable explanation.
        message: String,
    },

    /// The underlying `secret-vault` operation failed (source, network,
    /// encryption, metadata validation, …).
    #[error("secret vault error: {source}")]
    Vault {
        /// The original `secret-vault` error, boxed to keep `SecretError`
        /// small and `Send + Sync`.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl SecretError {
    /// Wrap a `secret-vault` (or other backend) error as [`SecretError::Vault`].
    #[must_use]
    pub fn vault(err: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Vault {
            source: Box::new(err),
        }
    }

    /// A configuration error with a message.
    #[must_use]
    pub fn config(message: impl Into<String>) -> Self {
        Self::Config {
            message: message.into(),
        }
    }
}
