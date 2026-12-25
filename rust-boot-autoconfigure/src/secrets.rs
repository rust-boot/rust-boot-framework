//! Default `SecretManager` registration for the `secrets` starter (ADR-0030,
//! LLD-11 §4).
//!
//! Provider *code* is a Cargo feature on `rust-boot-secrets`; the *active*
//! provider is `secrets.provider` at runtime. This module binds the config,
//! validates that the selected provider/encryption is compiled in, and
//! registers a lazily-initialized `SecretVaultManager` as `dyn SecretManager`
//! unless the application already registered one.
//!
//! Only sync-constructible work happens here. Source/vault construction and
//! the first refresh happen lazily on the first async operation or in
//! `SecretVaultLifecycle::start` (the `Lifecycle` phase).

use std::sync::Arc;

use rust_boot_core::{
    condition, AutoConfigureModuleDescriptor, Config, ContextBuilder, ContextError,
};
use rust_boot_secrets::{
    SecretEncryption, SecretManager, SecretProvider, SecretVaultManager, SecretsConfig,
};

/// Bind `secrets.*`; a malformed section aborts startup (ADR-0014).
fn secrets_config(config: &Config) -> Result<SecretsConfig, ContextError> {
    config
        .extract_prefix::<SecretsConfig>("secrets")
        .map_err(|e| ContextError::Config {
            reason: format!("secrets: {e}"),
        })
}

/// Whether the feature that compiles `provider` in is enabled in this build.
fn provider_compiled(provider: SecretProvider) -> bool {
    match provider {
        SecretProvider::Env | SecretProvider::Files => true,
        SecretProvider::Aws => cfg!(feature = "secrets-aws"),
        SecretProvider::Gcp => cfg!(feature = "secrets-gcp"),
        SecretProvider::Azure => cfg!(feature = "secrets-azure"),
        SecretProvider::Vault => cfg!(feature = "secrets-vault"),
    }
}

/// Whether the feature that compiles `encryption` in is enabled in this build.
fn encryption_compiled(encryption: SecretEncryption) -> bool {
    match encryption {
        SecretEncryption::None => true,
        SecretEncryption::Aead => cfg!(feature = "secrets-memory-encryption"),
    }
}

fn ensure_provider_available(provider: SecretProvider) -> Result<(), ContextError> {
    if provider_compiled(provider) {
        return Ok(());
    }
    let feature = provider
        .feature()
        .map(|f| format!("secrets-{f}"))
        .unwrap_or_else(|| "secrets".to_string());
    Err(ContextError::Config {
        reason: format!(
            "secrets: provider `{}` requires the `{feature}` Cargo feature",
            provider.as_str()
        ),
    })
}

fn ensure_encryption_available(encryption: SecretEncryption) -> Result<(), ContextError> {
    if encryption_compiled(encryption) {
        return Ok(());
    }
    let feature = encryption
        .feature()
        .map(|f| format!("secrets-{f}"))
        .unwrap_or_else(|| "secrets".to_string());
    Err(ContextError::Config {
        reason: format!(
            "secrets: encryption `{}` requires the `{feature}` Cargo feature",
            encryption.as_str()
        ),
    })
}

fn register_secret_manager(
    builder: &mut ContextBuilder,
    config: &Config,
) -> Result<(), ContextError> {
    let cfg = secrets_config(config)?;
    ensure_provider_available(cfg.provider)?;
    ensure_encryption_available(cfg.encryption)?;
    cfg.validate().map_err(|e| ContextError::Config {
        reason: e.to_string(),
    })?;

    let manager: Arc<dyn SecretManager + Send + Sync> =
        Arc::new(SecretVaultManager::from_config(cfg).with_base_dir(config.dir().to_path_buf()));
    builder.add_dyn(manager);
    Ok(())
}

/// Link-time anchor for this module's registration (see
/// `http_client_anchor` for why an unreferenced CGU can be dropped).
pub fn secrets_anchor() {}

/// Static registration (ADR-0007), order 50: secrets are available to every
/// later module (cache is 150, http-client is 200).
#[allow(unsafe_code)]
#[::rust_boot_core::__private::linkme::distributed_slice(::rust_boot_core::AUTOCONFIGURE_MODULES)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static SECRETS_MODULE: &AutoConfigureModuleDescriptor = &AutoConfigureModuleDescriptor::new(
    "rust-boot:autoconfigure:secrets",
    &[condition::<dyn SecretManager + Send + Sync>()],
    &[],
    &[condition::<dyn SecretManager + Send + Sync>()],
    &["secrets"],
    50,
    register_secret_manager,
);
