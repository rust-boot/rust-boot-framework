//! The cache error type (ADR-0028 §7).

/// Everything a cache operation can fail with.
///
/// `Send + Sync` so it can cross `.await` points and be stored in an
/// application's own error enum. Provider errors are wrapped, never
/// stringified at the source.
#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    /// The backend failed (I/O, protocol, connection, …).
    #[error("cache `{cache}`: {source}")]
    Backend {
        /// Cache name the operation was for.
        cache: String,
        /// Provider error, boxed to keep `CacheError` small and object-safe.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// A value could not be (de)serialized.
    #[error("cache `{cache}`: serialization failed: {message}")]
    Serialization {
        /// Cache name the operation was for.
        cache: String,
        /// Parser/serializer diagnostic.
        message: String,
    },
    /// The cache configuration is invalid or names an unavailable provider.
    #[error("cache `{cache}`: configuration error: {message}")]
    Config {
        /// Cache name (or `<manager>` when the whole manager is misconfigured).
        cache: String,
        /// What is wrong and how to fix it.
        message: String,
    },
    /// `cache.type` selected a provider whose Cargo feature is not compiled in.
    #[error("cache `{cache}`: provider `{provider}` is not compiled in (enable the matching Cargo feature)")]
    ProviderUnavailable {
        /// Cache name.
        cache: String,
        /// Provider from `cache.type`.
        provider: String,
    },
}

impl CacheError {
    /// Wrap a backend error.
    pub fn backend(
        cache: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::Backend {
            cache: cache.into(),
            source: Box::new(source),
        }
    }

    /// A serialization failure.
    pub fn serialization(cache: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Serialization {
            cache: cache.into(),
            message: message.into(),
        }
    }

    /// A configuration failure.
    pub fn config(cache: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Config {
            cache: cache.into(),
            message: message.into(),
        }
    }
}
