//! The `secrets.*` configuration tree (ADR-0030, LLD-11 §2.4).

use std::path::PathBuf;

use serde::Deserialize;

use crate::error::SecretError;
use crate::secret::SecretRef;

/// Which `secret-vault` source the auto-configuration selects.
///
/// This is a configuration enum only; it is not the `SecretProvider` trait
/// sketch from issue #4 (ADR-0030 §2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretProvider {
    /// Environment variables through `InsecureEnvSource` (default; dev/local).
    #[default]
    Env,
    /// Files through `FilesSource`.
    Files,
    /// AWS Secrets Manager (feature `aws`).
    Aws,
    /// Google Secret Manager (feature `gcp`).
    Gcp,
    /// Azure Key Vault (feature `azure`).
    Azure,
    /// HashiCorp Vault KV v2 (feature `vault`).
    Vault,
}

impl SecretProvider {
    /// The spelling used in `secrets.provider`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Files => "files",
            Self::Aws => "aws",
            Self::Gcp => "gcp",
            Self::Azure => "azure",
            Self::Vault => "vault",
        }
    }

    /// The `rust-boot-secrets` Cargo feature that compiles this provider in,
    /// if any. The umbrella/auto-configure feature is `secrets-<value>`.
    #[must_use]
    pub fn feature(self) -> Option<&'static str> {
        match self {
            Self::Env | Self::Files => None,
            Self::Aws => Some("aws"),
            Self::Gcp => Some("gcp"),
            Self::Azure => Some("azure"),
            Self::Vault => Some("vault"),
        }
    }
}

/// How values are protected while stored in memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretEncryption {
    /// Store values in the vault's store as-is (zeroized on drop).
    #[default]
    None,
    /// Encrypt in memory with AEAD (requires feature `memory-encryption`).
    Aead,
}

impl SecretEncryption {
    /// The spelling used in `secrets.encryption`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Aead => "aead",
        }
    }

    /// The `rust-boot-secrets` Cargo feature that compiles this mode in, if
    /// any. The umbrella/auto-configure feature is `secrets-<value>`.
    #[must_use]
    pub fn feature(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Aead => Some("memory-encryption"),
        }
    }
}

/// `secrets.files.*`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct FilesSourceConfig {
    /// Directory read by `FilesSource`; relative paths resolve against
    /// `Config::dir()`. `None` means the current directory.
    pub root_path: Option<PathBuf>,
}

/// `secrets.aws.*`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct AwsSourceConfig {
    /// AWS account id — required when `secrets.provider = aws`.
    pub account_id: String,
    /// Optional region override; otherwise the AWS shared config/SDK chain is
    /// used.
    pub region: Option<String>,
}

/// `secrets.gcp.*`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct GcpSourceConfig {
    /// Google Cloud project id — required when `secrets.provider = gcp`.
    pub project_id: String,
}

/// `secrets.azure.*`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct AzureSourceConfig {
    /// Key Vault URL — required when `secrets.provider = azure`.
    pub vault_url: String,
}

/// `secrets.vault.*`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct VaultSourceConfig {
    /// KV v2 mount path; `None` means secret-vault's default (`secret`).
    pub mount: Option<String>,
    /// Copy KV v2 metadata into secret metadata.
    pub read_metadata: bool,
}

/// `secrets.*` (ADR-0030, LLD-11 §2.4).
///
/// A `#[config]` component: once `rust-boot-secrets` is linked,
/// `Arc<SecretsConfig>` is injectable like any other config struct. The
/// section is strict; an unknown key is a startup error.
#[rust_boot_core::config(prefix = "secrets", strict)]
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SecretsConfig {
    /// Active source (`env` by default).
    pub provider: SecretProvider,
    /// In-memory encryption mode (`none` by default).
    pub encryption: SecretEncryption,
    /// References loaded eagerly by `SecretVaultLifecycle::start`.
    pub refs: Vec<SecretRef>,
    /// Background refresh interval for refs with `auto-refresh: true`;
    /// `None` or `Some(0)` disables the background task.
    pub refresh_interval_secs: Option<u64>,
    /// Refresh `secrets.refs` during `SecretVaultLifecycle::start` (fail fast).
    pub eager_refresh: bool,
    /// `secrets.files.*`.
    pub files: FilesSourceConfig,
    /// `secrets.aws.*`.
    pub aws: AwsSourceConfig,
    /// `secrets.gcp.*`.
    pub gcp: GcpSourceConfig,
    /// `secrets.azure.*`.
    pub azure: AzureSourceConfig,
    /// `secrets.vault.*`.
    pub vault: VaultSourceConfig,
}

impl Default for SecretsConfig {
    fn default() -> Self {
        Self {
            provider: SecretProvider::Env,
            encryption: SecretEncryption::None,
            refs: Vec::new(),
            refresh_interval_secs: None,
            eager_refresh: true,
            files: FilesSourceConfig::default(),
            aws: AwsSourceConfig::default(),
            gcp: GcpSourceConfig::default(),
            azure: AzureSourceConfig::default(),
            vault: VaultSourceConfig::default(),
        }
    }
}

impl SecretsConfig {
    /// Validate the configuration that can be checked without constructing a
    /// source: non-empty reference names and provider-required fields.
    ///
    /// Feature availability is checked separately (the selected provider or
    /// encryption may not be compiled in).
    pub fn validate(&self) -> Result<(), SecretError> {
        for secret_ref in &self.refs {
            secret_ref.validate()?;
        }
        let missing = match self.provider {
            SecretProvider::Aws if self.aws.account_id.trim().is_empty() => {
                Some("secrets.aws.account-id is required when secrets.provider = aws")
            }
            SecretProvider::Gcp if self.gcp.project_id.trim().is_empty() => {
                Some("secrets.gcp.project-id is required when secrets.provider = gcp")
            }
            SecretProvider::Azure if self.azure.vault_url.trim().is_empty() => {
                Some("secrets.azure.vault-url is required when secrets.provider = azure")
            }
            _ => None,
        };
        if let Some(message) = missing {
            return Err(SecretError::config(message));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::Config;

    fn cfg(toml: &str) -> SecretsConfig {
        Config::builder()
            .no_files()
            .no_process_env()
            .no_process_args()
            .toml_str(toml)
            .build()
            .unwrap()
            .extract_prefix::<SecretsConfig>("secrets")
            .unwrap()
    }

    #[test]
    fn absent_section_binds_defaults() {
        let c = cfg("");
        assert_eq!(c.provider, SecretProvider::Env);
        assert_eq!(c.encryption, SecretEncryption::None);
        assert!(c.refs.is_empty());
        assert_eq!(c.refresh_interval_secs, None);
        assert!(c.eager_refresh);
    }

    #[test]
    fn kebab_keys_and_refs_bind() {
        let c = cfg(r#"
[secrets]
provider = "aws"
encryption = "aead"
refresh-interval-secs = 300
eager-refresh = false
refs = [
  "db/password",
  { secret-ref = "db/user", auto-refresh = true },
]
[secrets.aws]
account-id = "123456789012"
region = "eu-west-1"
[secrets.files]
root-path = "secrets-dir"
[secrets.gcp]
project-id = "p"
[secrets.azure]
vault-url = "https://v.vault.azure.net"
[secrets.vault]
mount = "kv"
read-metadata = true
"#);
        assert_eq!(c.provider, SecretProvider::Aws);
        assert_eq!(c.encryption, SecretEncryption::Aead);
        assert_eq!(c.refresh_interval_secs, Some(300));
        assert!(!c.eager_refresh);
        assert_eq!(c.refs.len(), 2);
        assert_eq!(c.refs[0].name(), "db/password");
        assert!(c.refs[1].auto_refresh());
        assert_eq!(c.aws.account_id, "123456789012");
        assert_eq!(c.aws.region.as_deref(), Some("eu-west-1"));
        assert_eq!(c.files.root_path, Some(PathBuf::from("secrets-dir")));
        assert_eq!(c.gcp.project_id, "p");
        assert_eq!(c.azure.vault_url, "https://v.vault.azure.net");
        assert_eq!(c.vault.mount.as_deref(), Some("kv"));
        assert!(c.vault.read_metadata);
    }

    #[test]
    fn strict_rejects_typos() {
        let err = Config::builder()
            .no_files()
            .no_process_env()
            .no_process_args()
            .toml_str("[secrets]\nproviderr = \"aws\"")
            .build()
            .unwrap()
            .extract_prefix::<SecretsConfig>("secrets")
            .expect_err("strict config must reject unknown keys");
        assert!(err.to_string().contains("providerr"), "{err}");
    }

    #[test]
    fn unknown_enum_value_is_a_config_error() {
        let err = Config::builder()
            .no_files()
            .no_process_env()
            .no_process_args()
            .toml_str("[secrets]\nprovider = \"bogus\"")
            .build()
            .unwrap()
            .extract_prefix::<SecretsConfig>("secrets")
            .expect_err("unknown provider must fail");
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn nested_unknown_key_is_rejected() {
        let err = Config::builder()
            .no_files()
            .no_process_env()
            .no_process_args()
            .toml_str("[secrets.aws]\naccount-id = \"1\"\nbogus = true")
            .build()
            .unwrap()
            .extract_prefix::<SecretsConfig>("secrets")
            .expect_err("nested config is deny_unknown_fields");
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn validate_requires_provider_fields_and_non_empty_refs() {
        let aws = SecretsConfig {
            provider: SecretProvider::Aws,
            ..Default::default()
        };
        assert!(aws.validate().is_err());

        let ok = SecretsConfig {
            provider: SecretProvider::Aws,
            aws: AwsSourceConfig {
                account_id: "123".into(),
                region: None,
            },
            ..Default::default()
        };
        assert!(ok.validate().is_ok());

        let bad_ref = SecretsConfig {
            refs: vec![SecretRef::new(" ")],
            ..Default::default()
        };
        assert!(bad_ref.validate().is_err());
    }

    #[test]
    fn feature_names_match_umbrella() {
        assert_eq!(SecretProvider::Env.feature(), None);
        assert_eq!(SecretProvider::Files.feature(), None);
        assert_eq!(SecretProvider::Aws.feature(), Some("aws"));
        assert_eq!(SecretProvider::Gcp.feature(), Some("gcp"));
        assert_eq!(SecretProvider::Azure.feature(), Some("azure"));
        assert_eq!(SecretProvider::Vault.feature(), Some("vault"));
        assert_eq!(SecretEncryption::None.feature(), None);
        assert_eq!(SecretEncryption::Aead.feature(), Some("memory-encryption"));
    }
}
