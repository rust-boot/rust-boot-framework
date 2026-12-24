//! `secret-vault` type erasure, source selection and encryption construction
//! (ADR-0030 §5, LLD-11 §3.1, §3.4, §3.6).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use secret_vault::{
    EncryptedSecretValue, Secret, SecretVault, SecretVaultEncryption, SecretVaultKey,
    SecretVaultNoEncryption, SecretVaultRef, SecretVaultResult, SecretsSource,
};
use secret_vault_value::SecretValue;

use crate::config::{SecretEncryption, SecretProvider, SecretsConfig};
use crate::error::SecretError;

/// A `secret-vault` source held behind an `Arc` so the manager can keep it for
/// lazy vault construction and tests can share it.
pub(crate) struct SharedSource(pub(crate) Arc<dyn SecretsSource + Send + Sync>);

#[async_trait]
impl SecretsSource for SharedSource {
    fn name(&self) -> String {
        self.0.name()
    }

    async fn get_secrets(
        &self,
        references: &[SecretVaultRef],
    ) -> SecretVaultResult<HashMap<SecretVaultRef, Secret>> {
        self.0.get_secrets(references).await
    }
}

/// A type-erased `SecretVaultEncryption`, so `none` and `aead` share one
/// concrete vault type.
pub(crate) struct BoxedEncryption(pub(crate) Box<dyn SecretVaultEncryption + Send + Sync>);

#[async_trait]
impl SecretVaultEncryption for BoxedEncryption {
    async fn encrypt_value(
        &self,
        secret_vault_key: &SecretVaultKey,
        secret_value: &SecretValue,
    ) -> SecretVaultResult<EncryptedSecretValue> {
        self.0.encrypt_value(secret_vault_key, secret_value).await
    }

    async fn decrypt_value(
        &self,
        secret_vault_key: &SecretVaultKey,
        encrypted_secret_value: &EncryptedSecretValue,
    ) -> SecretVaultResult<SecretValue> {
        self.0
            .decrypt_value(secret_vault_key, encrypted_secret_value)
            .await
    }
}

/// The one concrete vault type used by the framework regardless of provider or
/// encryption mode.
pub(crate) type FrameworkVault = SecretVault<SharedSource, BoxedEncryption>;

/// Build the encryption layer selected by `secrets.encryption`.
pub(crate) fn build_encryption(mode: SecretEncryption) -> Result<BoxedEncryption, SecretError> {
    match mode {
        SecretEncryption::None => Ok(BoxedEncryption(Box::new(SecretVaultNoEncryption))),
        SecretEncryption::Aead => aead_encryption(),
    }
}

#[cfg(feature = "memory-encryption")]
fn aead_encryption() -> Result<BoxedEncryption, SecretError> {
    use secret_vault::aead_encryption::SecretVaultAeadEncryption;
    use secret_vault::backends::RustCrypto;

    let encryption = SecretVaultAeadEncryption::<RustCrypto>::new().map_err(SecretError::vault)?;
    Ok(BoxedEncryption(Box::new(encryption)))
}

#[cfg(not(feature = "memory-encryption"))]
fn aead_encryption() -> Result<BoxedEncryption, SecretError> {
    Err(SecretError::config(
        "secrets: encryption `aead` requires the `secrets-memory-encryption` Cargo feature",
    ))
}

/// Build the source selected by `secrets.provider`.
pub(crate) async fn build_provider_source(
    cfg: &SecretsConfig,
    base_dir: &Path,
    #[cfg(feature = "azure")] azure_credential: Option<
        &Arc<dyn azure_core::credentials::TokenCredential>,
    >,
) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
    match cfg.provider {
        SecretProvider::Env => {
            let source = secret_vault::InsecureEnvSource::new();
            Ok(Arc::new(source))
        }
        SecretProvider::Files => {
            let mut options = secret_vault::FilesSourceOptions::new();
            options.root_path = cfg.files.root_path.as_ref().map(|path| {
                let resolved = if path.is_absolute() {
                    path.clone()
                } else {
                    base_dir.join(path)
                };
                resolved.into_boxed_path()
            });
            let source = secret_vault::FilesSource::with_options(options);
            Ok(Arc::new(source))
        }
        SecretProvider::Aws => aws_source(&cfg.aws).await,
        SecretProvider::Gcp => gcp_source(&cfg.gcp).await,
        SecretProvider::Azure => {
            #[cfg(feature = "azure")]
            {
                azure_source(&cfg.azure, azure_credential).await
            }
            #[cfg(not(feature = "azure"))]
            {
                Err(provider_unavailable("azure", "secrets-azure"))
            }
        }
        SecretProvider::Vault => vault_source(&cfg.vault).await,
    }
}

#[cfg(any(
    not(feature = "aws"),
    not(feature = "gcp"),
    not(feature = "azure"),
    not(feature = "vault")
))]
fn provider_unavailable(provider: &str, feature: &str) -> SecretError {
    SecretError::config(format!(
        "secrets: provider `{provider}` requires the `{feature}` Cargo feature"
    ))
}

#[cfg(feature = "aws")]
async fn aws_source(
    cfg: &crate::config::AwsSourceConfig,
) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
    use secret_vault::aws::{AwsSecretManagerSource, AwsSecretManagerSourceOptions};

    let mut options = AwsSecretManagerSourceOptions::new(cfg.account_id.clone());
    if let Some(region) = &cfg.region {
        options.region = Some(aws_sdk_secretsmanager::config::Region::new(region.clone()));
    }
    let source = AwsSecretManagerSource::with_options(options)
        .await
        .map_err(SecretError::vault)?;
    Ok(Arc::new(source))
}

#[cfg(not(feature = "aws"))]
async fn aws_source(
    _cfg: &crate::config::AwsSourceConfig,
) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
    Err(provider_unavailable("aws", "secrets-aws"))
}

#[cfg(feature = "gcp")]
async fn gcp_source(
    cfg: &crate::config::GcpSourceConfig,
) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
    use secret_vault::gcp::GcpSecretManagerSource;

    let source = GcpSecretManagerSource::new(&cfg.project_id)
        .await
        .map_err(SecretError::vault)?;
    Ok(Arc::new(source))
}

#[cfg(not(feature = "gcp"))]
async fn gcp_source(
    _cfg: &crate::config::GcpSourceConfig,
) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
    Err(provider_unavailable("gcp", "secrets-gcp"))
}

#[cfg(feature = "azure")]
async fn azure_source(
    cfg: &crate::config::AzureSourceConfig,
    credential: Option<&Arc<dyn azure_core::credentials::TokenCredential>>,
) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
    use secret_vault::azure::AzureKeyVaultSource;

    let credential = credential.ok_or_else(|| {
        SecretError::config(
            "secrets: provider `azure` requires an application-supplied credential; \
             build the manager with SecretVaultManager::from_config(cfg)\
             .with_azure_credential(credential) and register it with \
             ContextBuilder::register_dyn",
        )
    })?;
    let source =
        AzureKeyVaultSource::new(&cfg.vault_url, credential.clone()).map_err(SecretError::vault)?;
    Ok(Arc::new(source))
}

#[cfg(feature = "vault")]
async fn vault_source(
    cfg: &crate::config::VaultSourceConfig,
) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
    use secret_vault::hashicorp::{HashiCorpVaultSource, HashiCorpVaultSourceOptions};

    let mut options = HashiCorpVaultSourceOptions::from_env().map_err(SecretError::vault)?;
    if let Some(mount) = &cfg.mount {
        options = options.with_mount(mount.clone());
    }
    if cfg.read_metadata {
        options = options.with_read_metadata(true);
    }
    let source = HashiCorpVaultSource::with_options(options).map_err(SecretError::vault)?;
    Ok(Arc::new(source))
}

#[cfg(not(feature = "vault"))]
async fn vault_source(
    _cfg: &crate::config::VaultSourceConfig,
) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
    Err(provider_unavailable("vault", "secrets-vault"))
}
