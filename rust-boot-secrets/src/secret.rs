//! Config-bindable secret locators (ADR-0030 §3, LLD-11 §2.1).
//!
//! A [`SecretRef`] names a secret and carries no secret material. It is the
//! only secret-related type that may appear in ordinary `#[config]` structs.

use secret_vault::{SecretName, SecretNamespace, SecretVaultKey, SecretVaultRef, SecretVersion};
use serde::de::{self, Deserialize, Deserializer};

use crate::error::SecretError;

fn default_true() -> bool {
    true
}

/// A non-sensitive locator for one secret.
///
/// Accepts either a plain string or a mapping in configuration:
///
/// ```yaml
/// database:
///   password: payment-service/db-password
///   username:
///     secret-ref: payment-service/db-username
///     version: "3"
///     namespace: prod
///     required: true
///     auto-refresh: true
///     allow-in-snapshots: false
/// ```
///
/// The mapping also accepts `name` for `secret-ref` and snake_case aliases for
/// the flags, so `RUST_BOOT_*` environment overrides can address them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretRef {
    name: String,
    version: Option<String>,
    namespace: Option<String>,
    required: bool,
    auto_refresh: bool,
    allow_in_snapshots: bool,
}

impl SecretRef {
    /// A reference to `name`, required by default.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: None,
            namespace: None,
            required: true,
            auto_refresh: false,
            allow_in_snapshots: false,
        }
    }

    /// The secret name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Optional source-specific version (e.g. `AWSCURRENT`, `3`).
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    /// Optional namespace (used when a source collection maps namespaces).
    #[must_use]
    pub fn namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    /// Whether a missing secret is an error (`true` by default).
    #[must_use]
    pub fn required(&self) -> bool {
        self.required
    }

    /// Whether background refresh includes this reference.
    #[must_use]
    pub fn auto_refresh(&self) -> bool {
        self.auto_refresh
    }

    /// Whether the reference may be included in secret-vault snapshots.
    #[must_use]
    pub fn allow_in_snapshots(&self) -> bool {
        self.allow_in_snapshots
    }

    /// Set the secret version.
    #[must_use]
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Set the namespace.
    #[must_use]
    pub fn with_namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self
    }

    /// Set whether the secret is required.
    #[must_use]
    pub fn with_required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    /// Set whether background refresh includes this reference.
    #[must_use]
    pub fn with_auto_refresh(mut self, auto_refresh: bool) -> Self {
        self.auto_refresh = auto_refresh;
        self
    }

    /// Set whether the reference may be included in snapshots.
    #[must_use]
    pub fn with_allow_in_snapshots(mut self, allow_in_snapshots: bool) -> Self {
        self.allow_in_snapshots = allow_in_snapshots;
        self
    }

    /// Reject an empty name.
    pub(crate) fn validate(&self) -> Result<(), SecretError> {
        if self.name.trim().is_empty() {
            return Err(SecretError::InvalidRef {
                reason: "secret name must not be empty".to_string(),
            });
        }
        Ok(())
    }

    /// Framework-internal conversion to the secret-vault reference type.
    pub(crate) fn to_vault_ref(&self) -> SecretVaultRef {
        let mut vault_ref = SecretVaultRef::new(SecretName::new(self.name.clone()));
        if let Some(version) = &self.version {
            vault_ref = vault_ref.with_secret_version(SecretVersion::new(version.clone()));
        }
        if let Some(namespace) = &self.namespace {
            vault_ref = vault_ref.with_namespace(SecretNamespace::new(namespace.clone()));
        }
        vault_ref
            .with_required(self.required)
            .with_auto_refresh(self.auto_refresh)
            .with_allow_in_snapshots(self.allow_in_snapshots)
    }

    /// Framework-internal identity key — matches secret-vault's key equality
    /// (name, version, namespace; flags are not part of the key).
    pub(crate) fn key(&self) -> SecretVaultKey {
        SecretVaultKey::from_parts(
            SecretName::new(self.name.clone()),
            self.version.clone().map(SecretVersion::new),
            self.namespace.clone().map(SecretNamespace::new),
        )
    }
}

impl From<&str> for SecretRef {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

impl From<String> for SecretRef {
    fn from(name: String) -> Self {
        Self::new(name)
    }
}

impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Name(String),
            Full(FullRef),
        }

        #[derive(serde::Deserialize)]
        #[serde(rename_all = "kebab-case", deny_unknown_fields)]
        struct FullRef {
            #[serde(rename = "secret-ref", alias = "secret_ref", alias = "name")]
            secret_ref: String,
            version: Option<String>,
            namespace: Option<String>,
            #[serde(default = "default_true")]
            required: bool,
            #[serde(default, alias = "auto_refresh")]
            auto_refresh: bool,
            #[serde(default, alias = "allow_in_snapshots")]
            allow_in_snapshots: bool,
        }

        match Repr::deserialize(deserializer)? {
            Repr::Name(name) => Ok(Self::new(name)),
            Repr::Full(full) => {
                let secret_ref = Self {
                    name: full.secret_ref,
                    version: full.version,
                    namespace: full.namespace,
                    required: full.required,
                    auto_refresh: full.auto_refresh,
                    allow_in_snapshots: full.allow_in_snapshots,
                };
                secret_ref.validate().map_err(de::Error::custom)?;
                Ok(secret_ref)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::Config;
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    struct Holder {
        password: SecretRef,
    }

    fn config(toml: &str) -> Config {
        Config::builder()
            .no_files()
            .no_process_env()
            .no_process_args()
            .toml_str(toml)
            .build()
            .expect("valid config")
    }

    fn parse(toml: &str) -> Holder {
        config(toml)
            .extract_prefix::<Holder>("database")
            .expect("valid secret ref")
    }

    fn parse_err(toml: &str) -> String {
        config(toml)
            .extract_prefix::<Holder>("database")
            .expect_err("invalid secret ref")
            .to_string()
    }

    #[test]
    fn plain_string_is_required_by_default() {
        let h = parse("[database]\npassword = \"db/password\"");
        assert_eq!(h.password.name(), "db/password");
        assert!(h.password.required());
        assert!(!h.password.auto_refresh());
        assert!(!h.password.allow_in_snapshots());
    }

    #[test]
    fn mapping_form_binds_all_fields() {
        let h = parse(
            r#"
[database.password]
secret-ref = "db/password"
version = "3"
namespace = "prod"
required = false
auto-refresh = true
allow-in-snapshots = true
"#,
        );
        assert_eq!(h.password.name(), "db/password");
        assert_eq!(h.password.version(), Some("3"));
        assert_eq!(h.password.namespace(), Some("prod"));
        assert!(!h.password.required());
        assert!(h.password.auto_refresh());
        assert!(h.password.allow_in_snapshots());
    }

    #[test]
    fn snake_case_aliases_bind() {
        let h = parse(
            r#"
[database.password]
secret_ref = "db/password"
auto_refresh = true
allow_in_snapshots = true
"#,
        );
        assert_eq!(h.password.name(), "db/password");
        assert!(h.password.auto_refresh());
        assert!(h.password.allow_in_snapshots());
    }

    #[test]
    fn name_alias_binds_and_empty_name_is_rejected() {
        let ok = parse("[database.password]\nname = \"db/password\"");
        assert_eq!(ok.password.name(), "db/password");

        let err = parse_err("[database.password]\nsecret-ref = \"  \"");
        assert!(err.contains("secret name"), "{err}");
    }

    #[test]
    fn unknown_mapping_key_is_rejected() {
        let err = parse_err("[database.password]\nsecret-ref = \"db/password\"\nbogus = true");
        assert!(!err.is_empty());
    }

    #[test]
    fn builders_set_flags() {
        let r = SecretRef::new("a")
            .with_version("1")
            .with_namespace("ns")
            .with_required(false)
            .with_auto_refresh(true)
            .with_allow_in_snapshots(true);
        assert_eq!(r.name(), "a");
        assert_eq!(r.version(), Some("1"));
        assert_eq!(r.namespace(), Some("ns"));
        assert!(!r.required());
        assert!(r.auto_refresh());
        assert!(r.allow_in_snapshots());
        assert_eq!(r.key(), r.to_vault_ref().key);
    }
}
