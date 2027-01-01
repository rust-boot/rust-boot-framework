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
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub security: SecurityConfig,
    pub analytics: AnalyticsConfig,
}

/// `app.analytics.*` — sample Kafka analytics event settings.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct AnalyticsConfig {
    /// Master switch for publishing/consuming downstream analytics events.
    pub enabled: bool,
    /// Kafka topic carrying `{ user_id, downstream_url }` events.
    pub topic: String,
}

impl Default for AnalyticsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            topic: "downstream-call-events".into(),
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
    /// Expected `azp` claim: the client the token was issued to. `aud` is not
    /// a reliable service binding for Keycloak (access tokens commonly carry
    /// `aud: account`), so the authorized party is checked instead.
    pub authorized_party: String,
    /// Expected `typ` claim: `Bearer` for access tokens, `ID` for ID tokens.
    /// Rejecting anything else keeps an ID token from being replayed as a
    /// bearer credential.
    pub token_type: String,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            issuer: "http://localhost:8081/realms/acme".into(),
            jwk_set_uri: "http://localhost:8081/realms/acme/protocol/openid-connect/certs".into(),
            authorized_party: "acme-web".into(),
            token_type: "Bearer".into(),
        }
    }
}

/// CGU anchor — see [`crate::pin_registrations`].
pub(crate) fn pin() {
    use std::any::TypeId;
    std::hint::black_box(TypeId::of::<AppConfig>());
}
