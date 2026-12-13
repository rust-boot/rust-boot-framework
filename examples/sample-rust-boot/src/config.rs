//! Application configuration bound from `app.*` (see `application.yml`).
//!
//! The framework-owned sections (`data`, `observability`, `context`) are bound
//! by rust-boot itself; this module only describes the sample's own knobs.
//! Environment overrides use the framework's `RUST_BOOT_` prefix and `__`
//! nesting, e.g. `RUST_BOOT_APP__SECURITY__JWK_SET_URI=…`.

use std::path::PathBuf;

use rust_boot_framework::config;

/// Root of this sample's config. `APP_CONFIG_DIR` lets the Docker image point
/// at `/app`; a local `cargo run` reads the file beside this crate.
#[must_use]
pub fn config_dir() -> PathBuf {
    std::env::var_os("APP_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")))
}

#[config(prefix = "app")]
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub security: SecurityConfig,
    pub downstream: DownstreamConfig,
    /// Comma-separated browser origins allowed to call the API directly.
    pub cors_allowed_origins: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            database: DatabaseConfig::default(),
            security: SecurityConfig::default(),
            downstream: DownstreamConfig::default(),
            cors_allowed_origins: "http://localhost:3000,http://localhost:5173".into(),
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub port: u16,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self { port: 8080 }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    /// SeaORM/sqlx SQLite URL. A file URL keeps the data across restarts, like
    /// the Spring sample's file-backed H2.
    pub url: String,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: "sqlite://acme.db?mode=rwc".into(),
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct SecurityConfig {
    /// Expected `iss` claim. Keycloak issues the browser-facing URL, which can
    /// differ from the container-internal JWKS URL.
    pub issuer: String,
    /// JWKS endpoint used for signature validation.
    pub jwk_set_uri: String,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            issuer: "http://localhost:8081/realms/acme".into(),
            jwk_set_uri: "http://localhost:8081/realms/acme/protocol/openid-connect/certs".into(),
        }
    }
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct DownstreamConfig {
    pub jwt: JwtDownstreamConfig,
    pub mtls: MtlsDownstreamConfig,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct JwtDownstreamConfig {
    pub base_url: String,
}

impl Default for JwtDownstreamConfig {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:8082".into(),
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct MtlsDownstreamConfig {
    pub base_url: String,
    /// PEM client certificate and private key (the Spring sample used the
    /// equivalent PKCS#12 bundle; rustls takes PEM directly).
    pub client_cert: String,
    pub client_key: String,
    /// Trust anchor for the downstream server certificate.
    pub ca_cert: String,
}

impl Default for MtlsDownstreamConfig {
    fn default() -> Self {
        Self {
            base_url: "https://localhost:8443".into(),
            client_cert: "certs/client.crt".into(),
            client_key: "certs/client.key".into(),
            ca_cert: "certs/ca.crt".into(),
        }
    }
}

/// Resolve a certificate path from config: absolute paths are used as-is;
/// relative paths are anchored at the crate (or the Docker `/app` directory).
#[must_use]
pub fn resolve_path(path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        config_dir().join(path)
    }
}

/// CGU anchor — see [`crate::pin_registrations`].
pub(crate) fn pin() {
    use std::any::TypeId;
    std::hint::black_box(TypeId::of::<AppConfig>());
}
