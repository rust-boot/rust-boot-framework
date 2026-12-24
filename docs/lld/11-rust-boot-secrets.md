# LLD 11 — `rust-boot-secrets`

**Purpose:** Specify the `rust-boot-secrets` boundary crate: the `SecretManager` API,
`SecretRef` locators, `secrets.*` configuration, the `secret-vault` adapter (type erasure,
lazy initialization, refresh and rotation), the `SecretVaultLifecycle` component, and the
auto-configuration that registers exactly one `dyn SecretManager`.

**Feeds from:** HLD-05 `docs/hld/05-secret-management.md`, ADR-0030, ADR-0001, ADR-0007,
ADR-0008, ADR-0013, ADR-0014, ADR-0019, ADR-0028.

**Feeds into:** `lld/02` (the `secrets` auto-configuration module), `lld/05` (actuator
redaction unchanged), `lld/06` (mapping table).

---

## 1. Crate layout and Cargo features

```text
rust-boot-secrets/src/
├── lib.rs        re-exports + crate docs
├── config.rs     SecretsConfig, SecretProvider, SecretEncryption, source sub-configs
├── error.rs      SecretError
├── secret.rs     SecretRef (config-bindable locator) + conversion to SecretVaultRef
├── manager.rs    SecretManager trait + SecretVaultManager (default implementation)
├── memory.rs     InMemorySecretManager (deterministic test/development seam)
├── lifecycle.rs  SecretVaultLifecycle (#[component(lifecycle)])
└── source.rs     SecretSource factory (env/files/aws/gcp/azure/vault) + type erasure
```

Public surface (`lib.rs`):

```rust
pub use config::{
    AwsSourceConfig, AzureSourceConfig, FilesSourceConfig, GcpSourceConfig,
    SecretEncryption, SecretProvider, SecretsConfig, VaultSourceConfig,
};
pub use error::SecretError;
pub use lifecycle::SecretVaultLifecycle;
pub use manager::{SecretManager, SecretVaultManager};
pub use memory::InMemorySecretManager;
pub use secret::SecretRef;

// Re-export the existing secret type so consumers need only this crate.
pub use rust_boot_core::{ExposeSecret, SecretString};
```

`Cargo.toml` (relevant parts; all workspace settings inherited):

```toml
[package]
name = "rust-boot-secrets"
version.workspace = true
edition.workspace = true
license.workspace = true
rust-version.workspace = true
authors.workspace = true
repository.workspace = true
description = "Secret management boundary backed by secret-vault (ADR-0030)."

[dependencies]
async-trait = { workspace = true }
serde = { workspace = true }
thiserror = { workspace = true }
tokio = { workspace = true }
tracing = { workspace = true }

rust-boot-core = { workspace = true }

# Exact pins: secret-vault's README asks for audited versions (ADR-0030 §5).
secret-vault = { workspace = true }
# SecretVaultEncryption's signature uses SecretValue; secret-vault does not re-export it.
secret-vault-value = { workspace = true }

# Azure credential type for the programmatic Azure source (feature `azure`).
azure_core = { workspace = true, optional = true }
# Only needed for the optional `secrets.aws.region` override.
aws-sdk-secretsmanager = { workspace = true, optional = true }

[features]
default = []

# Base (always): env + files sources.
aws = ["secret-vault/aws-secretmanager", "dep:aws-sdk-secretsmanager"]
gcp = ["secret-vault/gcp-secretmanager", "secret-vault/gcp-tls-roots"]
azure = ["secret-vault/azure-keyvault", "dep:azure_core"]
vault = ["secret-vault/hashicorp-vault"]
memory-encryption = ["secret-vault/rustcrypto"]

[package.metadata.docs.rs]
all-features = true
rustdoc-args = ["--cfg", "docsrs"]
```

Workspace-level additions that the snippet references:

```toml
[workspace.package]
rust-version = "1.99"   # was 1.94; required by secret-vault 3.3/3.4 (ADR-0030 §6)

[workspace.dependencies]
secret-vault = { version = "=3.4.0", default-features = false }
secret-vault-value = { version = "=1.0.4", features = ["hex"] }
azure_core = "1.1"
aws-sdk-secretsmanager = "1"
```

The Azure and AWS crates are optional dependencies of `rust-boot-secrets` only; the
Azure/AWS SDK versions are aligned with the versions `secret-vault` itself resolves.

`default = []` is deliberate: the base build carries no cloud SDK. `gcp` includes
`gcp-tls-roots` because `secret-vault`'s `compile_error!` rejects `gcp-secretmanager`
without one of `gcp-tls-roots` / `gcp-tls-webpki`. `vault` enables both
`hashicorp-vault-tls-roots` and `hashicorp-vault-tls-aws-lc-rs` through secret-vault's
`hashicorp-vault` alias. `memory-encryption` selects the pure-Rust `rustcrypto` AEAD
backend.

Workspace additions: add `rust-boot-secrets` to `[workspace] members`, add
`rust-boot-secrets = { path = "rust-boot-secrets", version = "0.4.0" }` to
`[workspace.dependencies]`, and add the optional dependency/features to
`rust-boot-autoconfigure` and `rust-boot-framework` (§5).

## 2. Public types and traits

### 2.1 `SecretRef` (`secret.rs`)

A non-sensitive locator for one secret. It is the only secret-related type that may appear
in ordinary configuration structs.

```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretRef {
    name: String,
    version: Option<String>,
    namespace: Option<String>,
    required: bool,           // default true
    auto_refresh: bool,      // default false
    allow_in_snapshots: bool, // default false
}

impl SecretRef {
    pub fn new(name: impl Into<String>) -> Self; // required = true, others false
    pub fn name(&self) -> &str;
    pub fn version(&self) -> Option<&str>;
    pub fn namespace(&self) -> Option<&str>;
    pub fn required(&self) -> bool;
    pub fn auto_refresh(&self) -> bool;
    pub fn allow_in_snapshots(&self) -> bool;

    pub fn with_version(self, version: impl Into<String>) -> Self;
    pub fn with_namespace(self, namespace: impl Into<String>) -> Self;
    pub fn with_required(self, required: bool) -> Self;
    pub fn with_auto_refresh(self, auto_refresh: bool) -> Self;
    pub fn with_allow_in_snapshots(self, allow_in_snapshots: bool) -> Self;
}
```

Accepted configuration forms (custom `Deserialize`):

```yaml
database:
  password: payment-service/db-password           # shorthand
  username:
    secret-ref: payment-service/db-username        # canonical mapping
    version: "3"
    namespace: prod
    required: true
    auto-refresh: true
    allow-in-snapshots: false
```

The mapping form also accepts `name` as an alias for `secret-ref`, and `secret_ref`,
`auto_refresh` and `allow_in_snapshots` as aliases so `RUST_BOOT_*` environment overrides
(which nest via `__` and lowercase segments, e.g.
`RUST_BOOT_DATABASE__USERNAME__SECRET_REF`) can address the same keys. Unknown keys in
the mapping are rejected (`deny_unknown_fields`).

Internal conversion mirrors `secret-vault`'s key model:

```rust
pub(crate) fn to_secret_vault_ref(r: &SecretRef) -> SecretVaultRef {
    let mut v = SecretVaultRef::new(SecretName::new(r.name.clone()));
    if let Some(version) = &r.version {
        v = v.with_secret_version(SecretVersion::new(version.clone()));
    }
    if let Some(namespace) = &r.namespace {
        v = v.with_namespace(SecretNamespace::new(namespace.clone()));
    }
    v.with_required(r.required)
        .with_auto_refresh(r.auto_refresh)
        .with_allow_in_snapshots(r.allow_in_snapshots)
}
```

Identity for registration (deduplication and lookup) is the secret-vault key
`(name, version, namespace)`; flags are not part of the key. If the same key is requested
twice with different flags, the first registration wins — configure `auto-refresh` on
`secrets.refs` if a ref needs it. An empty name is rejected with
`SecretError::InvalidRef`.

### 2.2 `SecretManager` (`manager.rs`)

Object-safe async trait registered as `Arc<dyn SecretManager + Send + Sync>`:

```rust
#[async_trait]
pub trait SecretManager: Send + Sync {
    /// Look up a secret. `Ok(None)` means "not present and not required".
    async fn get(&self, secret_ref: &SecretRef) -> Result<Option<SecretString>, SecretError>;

    /// Look up a secret, failing with `SecretError::NotFound` when absent.
    async fn require(&self, secret_ref: &SecretRef) -> Result<SecretString, SecretError> {
        self.get(secret_ref)
            .await?
            .ok_or_else(|| SecretError::NotFound {
                name: secret_ref.name().to_string(),
            })
    }

    /// Refresh every registered reference from the configured source.
    async fn refresh(&self) -> Result<(), SecretError>;

    /// Fail-fast initial load (called by `SecretVaultLifecycle::start`).
    async fn warm_up(&self) -> Result<(), SecretError> { Ok(()) }

    /// Start the periodic refresher, if configured.
    async fn start_auto_refresh(&self) -> Result<(), SecretError> { Ok(()) }

    /// Stop and await the periodic refresher.
    async fn stop_auto_refresh(&self) {}

    /// References registered with the manager (config refs + lazily requested ones).
    fn registered_refs(&self) -> Vec<SecretRef> { Vec::new() }
}
```

Only `get` and `refresh` are required; the rest have inert defaults so an application or
test can substitute a minimal implementation via `ContextBuilder::register_dyn` /
`TestApp::replace_dyn`. The value type is the existing `rust_boot_core::SecretString`
(`secrecy::SecretString`): redacted `Debug`/`Display`, zeroize-on-drop, no `Serialize`.
Values returned are snapshots and do not update in place when the vault refreshes.

### 2.3 `SecretError` (`error.rs`)

```rust
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("secret `{name}` not found")]
    NotFound { name: String },

    #[error("secret `{name}` is not valid UTF-8")]
    NotUtf8 { name: String },

    #[error("invalid secret reference: {reason}")]
    InvalidRef { reason: String },

    #[error("secret configuration error: {message}")]
    Config { message: String },

    #[error("secret vault error: {source}")]
    Vault {
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}
```

Errors carry secret **names** and locators only, never secret values. `SecretVaultError`
is boxed (and is `Send + Sync`), so `SecretError` can cross `.await` points and be stored
in an application error enum. `SecretVaultError::DataNotFoundError`, when raised while
loading a specific reference, is translated to `SecretError::NotFound { name }`; all other
secret-vault failures become `SecretError::Vault`.

### 2.4 `SecretsConfig` (`config.rs`)

`#[rust_boot_core::config(prefix = "secrets", strict)]` so an unknown key under `secrets:`
is a startup `ContextError::Config` (ADR-0014) and `Arc<SecretsConfig>` is injectable.

```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretProvider {
    #[default]
    Env,
    Files,
    Aws,
    Gcp,
    Azure,
    Vault,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretEncryption {
    #[default]
    None,
    Aead,
}

#[rust_boot_core::config(prefix = "secrets", strict)]
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SecretsConfig {
    pub provider: SecretProvider,                 // default: Env
    pub encryption: SecretEncryption,             // default: None
    pub refs: Vec<SecretRef>,                     // default: []
    pub refresh_interval_secs: Option<u64>,       // None / Some(0) = no background refresh
    pub eager_refresh: bool,                      // default: true
    pub files: FilesSourceConfig,
    pub aws: AwsSourceConfig,
    pub gcp: GcpSourceConfig,
    pub azure: AzureSourceConfig,
    pub vault: VaultSourceConfig,
}
```

`Default` is implemented manually so `eager_refresh` defaults to `true` (the `#[config]`
macro aliases `refresh_interval_secs` to `refresh-interval-secs`; nested structs use
`#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]`). `SecretsConfig::validate()`
returns `Result<(), SecretError>` and is called by auto-configuration (fail-fast at build)
and again by `ensure_vault()`.

| Key | Default | Meaning |
|---|---|---|
| `secrets.provider` | `env` | `env \| files \| aws \| gcp \| azure \| vault`; selects the active source |
| `secrets.encryption` | `none` | `none \| aead`; `aead` requires the `memory-encryption` crate feature |
| `secrets.refs` | `[]` | References to load eagerly; each is a string or mapping (§2.1) |
| `secrets.refresh-interval-secs` | none | Interval for refreshing refs with `auto-refresh: true`; absent or `0` disables the background task |
| `secrets.eager-refresh` | `true` | Refresh `secrets.refs` during `Lifecycle::start` (fail-fast) |
| `secrets.files.root-path` | none (`.`) | Root directory for `FilesSource`; relative paths resolve against `Config::dir()` |
| `secrets.aws.account-id` | required for `aws` | AWS account ID (12-digit account) passed to `AwsSecretManagerSource` |
| `secrets.aws.region` | none (SDK chain) | Optional override for `AwsSecretManagerSourceOptions.region` |
| `secrets.gcp.project-id` | required for `gcp` | Google Cloud project ID |
| `secrets.azure.vault-url` | required for `azure` | Key Vault URL, e.g. `https://my-vault.vault.azure.net` |
| `secrets.vault.mount` | none (`secret`) | KV v2 mount path passed to `HashiCorpVaultSource` |
| `secrets.vault.read-metadata` | `false` | Copy Vault KV metadata into secret metadata |

Provider credential handling stays with the underlying SDK, never in `secrets.*`:

- **env** — `InsecureEnvSource`: variable name equals the secret name (and uppercase
  fallback; `_V{version}` suffix when a version is set). Development/local only.
- **files** — `FilesSource`: reads `<root>/<name>` (version suffix `_v{version}`).
- **aws** — `AwsSecretManagerSource::new` / `with_options` (async constructor; AWS shared
  config, env, IMDS credentials). Region falls back to the AWS shared config when
  omitted.
- **gcp** — `GcpSecretManagerSource::new(project_id)` (async constructor; `gcloud-sdk`
  default auth).
- **azure** — `AzureKeyVaultSource::new(vault_url, credential)`; credential comes from
  application code (§4.3).
- **vault** — `HashiCorpVaultSource::with_options(HashiCorpVaultSourceOptions::from_env())`
  with optional mount/read-metadata overrides.

### 2.5 `SecretVaultLifecycle` (`lifecycle.rs`)

```rust
pub struct SecretVaultLifecycle {
    secrets: Arc<dyn SecretManager + Send + Sync>,
}

#[rust_boot_core::component(lifecycle)]
impl SecretVaultLifecycle {
    pub fn new(secrets: Arc<dyn SecretManager + Send + Sync>) -> Self {
        Self { secrets }
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for SecretVaultLifecycle {
    async fn start(&self) -> Result<(), LifecycleError> {
        self.secrets
            .warm_up()
            .await
            .map_err(|e| Box::new(e) as LifecycleError)?;
        self.secrets
            .start_auto_refresh()
            .await
            .map_err(|e| Box::new(e) as LifecycleError)?;
        Ok(())
    }

    async fn stop(&self) -> Result<(), LifecycleError> {
        self.secrets.stop_auto_refresh().await;
        Ok(())
    }
}
```

- Because the crate uses `#[component(lifecycle)]`, linking `rust-boot-secrets` registers
  this component through `COMPONENTS` (ADR-0007). Its only dependency is
  `Arc<dyn SecretManager + Send + Sync>`, satisfied either by autoconfigure or by an
  application registration.
- `warm_up` + `start_auto_refresh` run in `AppContext::start()` before the user body
  (`rust_boot_core::run_with`), and `stop_auto_refresh` runs during `AppContext::stop()`.
- A component whose own `Lifecycle::start` runs before this one is not broken: the first
  `get`/`require` lazily initializes and loads the requested ref (§3.3). Lifecycle order
  only decides which refresh error surfaces first.

### 2.6 `InMemorySecretManager` (`memory.rs`)

A small deterministic implementation for tests and local experiments:

```rust
pub struct InMemorySecretManager {
    secrets: std::sync::RwLock<HashMap<SecretRef, SecretString>>,
}

impl InMemorySecretManager {
    pub fn new() -> Self;
    pub fn with_secrets<I>(secrets: I) -> Self
    where
        I: IntoIterator<Item = (SecretRef, SecretString)>;
    pub fn insert(&self, secret_ref: SecretRef, value: SecretString);
}

#[async_trait]
impl SecretManager for InMemorySecretManager {
    async fn get(&self, secret_ref: &SecretRef) -> Result<Option<SecretString>, SecretError> {
        Ok(self.secrets.read().unwrap().get(secret_ref).cloned())
    }
    async fn refresh(&self) -> Result<(), SecretError> { Ok(()) }
    fn registered_refs(&self) -> Vec<SecretRef> {
        self.secrets.read().unwrap().keys().cloned().collect()
    }
}
```

`secrecy 0.10`'s `SecretString` is `Clone` (ADR-0013 implementation note), so `get` returns
a redacted, zeroizing snapshot. The manager is meant for `TestApp::replace_dyn` or unit
tests; it does no I/O and no background refresh.

## 3. Default implementation — `SecretVaultManager`

### 3.1 Type erasure over secret-vault generics

`secret-vault` builds `SecretVault<S, E>` where `S: SecretsSource`, `E: SecretVaultEncryption`.
The framework has one concrete vault type regardless of provider or encryption choice, so
it wraps both in erased adapters. `secret-vault` has no blanket `SecretsSource` impl for
`Box<dyn SecretsSource>` and does not expose its internal `SecretVaultStore`, so this
wrapper is what makes a runtime-selected source possible:

```rust
struct SharedSource(Arc<dyn SecretsSource + Send + Sync>);

#[async_trait]
impl SecretsSource for SharedSource {
    fn name(&self) -> String { self.0.name() }
    async fn get_secrets(
        &self,
        references: &[SecretVaultRef],
    ) -> SecretVaultResult<HashMap<SecretVaultRef, Secret>> {
        self.0.get_secrets(references).await
    }
}

struct BoxedEncryption(Box<dyn SecretVaultEncryption + Send + Sync>);

#[async_trait]
impl SecretVaultEncryption for BoxedEncryption {
    async fn encrypt_value(
        &self,
        key: &SecretVaultKey,
        value: &secret_vault_value::SecretValue,
    ) -> SecretVaultResult<EncryptedSecretValue> { /* delegate */ }

    async fn decrypt_value(
        &self,
        key: &SecretVaultKey,
        encrypted: &EncryptedSecretValue,
    ) -> SecretVaultResult<secret_vault_value::SecretValue> { /* delegate */ }
}

type FrameworkVault = SecretVault<SharedSource, BoxedEncryption>;
```

`secret-vault-value` is a direct dependency solely because `SecretVaultEncryption`'s methods
name `secret_vault_value::SecretValue` and `secret-vault` does not re-export it.

### 3.2 `SecretVaultManager` shape

```rust
pub struct SecretVaultManager {
    config: SecretsConfig,
    base_dir: PathBuf,
    preset_source: Option<Arc<dyn SecretsSource + Send + Sync>>,
    #[cfg(feature = "azure")]
    azure_credential: Option<Arc<dyn azure_core::credentials::TokenCredential>>,
    state: tokio::sync::OnceCell<Arc<VaultHandle>>,
    refresher: tokio::sync::Mutex<Option<RefreshTask>>,
}

struct VaultHandle {
    vault: tokio::sync::RwLock<FrameworkVault>,
    refs: std::sync::Mutex<Vec<SecretRef>>, // short sections only; never held across .await
    refresh_lock: tokio::sync::Mutex<()>,   // serializes source refreshes
}

struct RefreshTask {
    shutdown: tokio::sync::watch::Sender<bool>,
    handle: tokio::task::JoinHandle<()>,
}
```

Public constructors:

```rust
impl SecretVaultManager {
    /// Build from `secrets.*`; vault/source are created lazily on first async use.
    pub fn from_config(config: SecretsConfig) -> Self;

    /// Relative `secrets.files.root-path` resolves against this directory (the `Config::dir()`).
    pub fn with_base_dir(self, dir: impl Into<PathBuf>) -> Self;

    /// Advanced: use an already-constructed secret-vault source instead of `secrets.provider`.
    pub fn with_source(self, source: Arc<dyn SecretsSource + Send + Sync>) -> Self;

    /// Azure Key Vault needs a TokenCredential from application code (feature `azure`).
    #[cfg(feature = "azure")]
    pub fn with_azure_credential(
        self,
        credential: Arc<dyn azure_core::credentials::TokenCredential>,
    ) -> Self;
}
```

`SecretVaultManager` implements `SecretManager`.

### 3.3 Initialization and request path

`ensure_vault()` is a `tokio::sync::OnceCell::get_or_try_init` closure:

1. validate `SecretsConfig` (provider-specific required fields, non-empty ref names);
2. choose the source: `preset_source` if set, otherwise `build_provider_source(...)` (async
   for AWS/GCP; sync for env/files/vault/azure);
3. build the encryption layer (§3.4);
4. `SecretVaultBuilder::with_source(SharedSource(source)).with_encryption(encryption).build()`
   (synchronous);
5. register the deduplicated `secrets.refs` with `vault.add_secret_ref(...)`;
6. store an `Arc<VaultHandle>` in the `OnceCell`.

A failed initialization returns the error and leaves the `OnceCell` empty, so a later
attempt retries. A missing optional reference is not negatively cached: each `get` for
it retries the source (v1 keeps no miss markers).

`get(secret_ref)`:

1. `let handle = self.ensure_vault().await?;`
2. Fast path: `handle.vault.read().await.get_secret_by_ref(&vault_ref).await`; on a hit,
   convert the value to `SecretString` and return.
3. Slow path: acquire `handle.refresh_lock`; re-check the read path; register the ref if it
   is not in `handle.refs` (`vault.write().await.add_secret_ref(&vault_ref)`); call
   `vault.read().await.refresh_only_not_present().await` (fetches every registered ref
   missing from the store); read again and return `Ok(Some(value))` or `Ok(None)`.
   If that refresh fails and this call newly registered the reference, the registration is
   rolled back (`SecretVault::remove_secret_ref`) so one failed lazy lookup cannot poison
   later lookups of unrelated secrets.

`refresh()` acquires `refresh_lock` and calls `SecretVault::refresh()` under a read lock
(`refresh` takes `&self`); it refreshes every registered ref. `warm_up()` calls
`ensure_vault()` and, when `eager_refresh` is true and `refs` is non-empty, performs one
refresh. This serializes refreshes without blocking ordinary `get` hits, which only hold the
read lock.

`start_auto_refresh()`:

- requires `refresh_interval_secs = Some(n)` with `n > 0`; otherwise returns `Ok(())`;
- spawns a Tokio task that ticks every `n` seconds (the immediate first tick is consumed
  before the loop, mirroring `SecretVaultAutoRefresher`), calls
  `refresh_lock` → `vault.read().await.refresh_only(|r| r.auto_refresh).await`, logs a
  warning on failure (`target: "rust_boot::secrets"`, ref names only) and continues;
- stops when the `watch` channel is signaled; `stop_auto_refresh()` sends `true`, awaits the
  join handle and clears the slot. Starting twice stops the previous task first.

`SecretVaultAutoRefresher` is not used directly because it requires a concrete
`Arc<SecretVault<S, E>>` shared before references are registered, while `SecretVaultManager`
keeps the vault behind a `RwLock` so references can be added lazily. The refresher loop is
the only glue written here; all caching, storage, encryption and source I/O remains in
`secret-vault`.

### 3.4 Encryption

```rust
fn build_encryption(mode: SecretEncryption) -> Result<BoxedEncryption, SecretError> {
    match mode {
        SecretEncryption::None => Ok(BoxedEncryption(Box::new(SecretVaultNoEncryption))),
        SecretEncryption::Aead => aead_encryption(),
    }
}

#[cfg(feature = "memory-encryption")]
fn aead_encryption() -> Result<BoxedEncryption, SecretError> {
    use secret_vault::aead_encryption::SecretVaultAeadEncryption;
    use secret_vault::backends::RustCrypto;
    let enc = SecretVaultAeadEncryption::<RustCrypto>::new()
        .map_err(|e| SecretError::Vault { source: Box::new(e) })?;
    Ok(BoxedEncryption(Box::new(enc)))
}

#[cfg(not(feature = "memory-encryption"))]
fn aead_encryption() -> Result<BoxedEncryption, SecretError> {
    Err(SecretError::Config {
        message: "secrets: encryption `aead` requires the `secrets-memory-encryption` Cargo feature".into(),
    })
}
```

`SecretVaultAeadEncryption::<RustCrypto>::new()` generates a fresh AES-256-GCM key for the
vault instance; the key lives only in process memory.

### 3.5 Value conversion

```rust
fn into_secret_string(secret: Secret, name: &str) -> Result<SecretString, SecretError> {
    let text = secret
        .value
        .sensitive_value_to_str()
        .map_err(|_| SecretError::NotUtf8 { name: name.to_string() })?;
    Ok(SecretString::new(text.to_string().into_boxed_str()))
}
```

`secret-vault`'s `SecretValue` zeroizes its bytes on drop and prints `***` in `Debug`;
`SecretString` does the same for the copied UTF-8 value. No metadata is exposed in v1.
Non-UTF-8 values produce `SecretError::NotUtf8`; no lossy conversion happens.

### 3.6 Source construction (`source.rs`)

```rust
async fn build_provider_source(
    cfg: &SecretsConfig,
    base_dir: &Path,
    #[cfg(feature = "azure")]
    azure_credential: Option<&Arc<dyn azure_core::credentials::TokenCredential>>,
) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
    match cfg.provider {
        SecretProvider::Env => Ok(Arc::new(InsecureEnvSource::new())),
        SecretProvider::Files => { /* FilesSourceOptions::new(), root_path resolved against base_dir */ }
        SecretProvider::Aws => { /* AwsSecretManagerSource::with_options(...).await */ }
        SecretProvider::Gcp => { /* GcpSecretManagerSource::new(&cfg.gcp.project_id).await */ }
        SecretProvider::Azure => { /* AzureKeyVaultSource::new(&cfg.azure.vault_url, credential.clone()) */ }
        SecretProvider::Vault => { /* HashiCorpVaultSource host options from_env + mount/read_metadata */ }
    }
}
```

Provider-specific details:

- **files** — `FilesSourceOptions { root_path }`; a relative `secrets.files.root-path` is
  joined onto `base_dir` (`Config::dir()`), matching ADR-0027's convention for paths in
  config values.
- **aws** — `AwsSecretManagerSourceOptions::new(account_id)`; if `secrets.aws.region` is
  set, assign `region = Some(aws_sdk_secretsmanager::config::Region::new(value))`; call
  `AwsSecretManagerSource::with_options(options).await`. Both the options builder and
  source constructor live behind `#[cfg(feature = "aws")]`.
- **gcp** — `GcpSecretManagerSource::new(&cfg.gcp.project_id).await` behind
  `#[cfg(feature = "gcp")]`.
- **azure** — `AzureKeyVaultSource::new(vault_url, credential)` behind
  `#[cfg(feature = "azure")]`; if no credential was provided, return `SecretError::Config`
  instructing the application to build the manager with
  `SecretVaultManager::from_config(cfg).with_azure_credential(credential)` and register it
  with `ContextBuilder::register_dyn`.
- **vault** — `HashiCorpVaultSourceOptions::from_env()` then optional
  `.with_mount(...)` / `.with_read_metadata(...)`, wrapped by
  `HashiCorpVaultSource::with_options(options)`.
- **feature off** — the `match` arm is `#[cfg(not(feature = "..."))]` and returns
  `SecretError::Config` naming the missing feature. Auto-configuration also checks this at
  build time (§4.2), so the runtime path is defense in depth.

## 4. Auto-configuration and wiring

### 4.1 Module descriptor

`rust-boot-autoconfigure/src/secrets.rs`, compiled under `#[cfg(feature = "secrets")]`:

```rust
#[::rust_boot_core::__private::linkme::distributed_slice(::rust_boot_core::AUTOCONFIGURE_MODULES)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static SECRETS_MODULE: &AutoConfigureModuleDescriptor = &AutoConfigureModuleDescriptor::new(
    "rust-boot:autoconfigure:secrets",
    &[condition::<dyn SecretManager + Send + Sync>()],  // provides
    &[],                                               // requires
    &[condition::<dyn SecretManager + Send + Sync>()],  // backs off (app manager wins)
    &["secrets"],
    50,                                                // before cache (150) and http-client (200)
    register_secret_manager,
);

fn register_secret_manager(
    builder: &mut ContextBuilder,
    config: &Config,
) -> Result<(), ContextError> {
    let cfg = config
        .extract_prefix::<SecretsConfig>("secrets")
        .map_err(|e| ContextError::Config { reason: format!("secrets: {e}") })?;

    ensure_provider_available(cfg.provider)?;
    ensure_encryption_available(cfg.encryption)?;
    cfg.validate()
        .map_err(|e| ContextError::Config { reason: e.to_string() })?;

    let manager: Arc<dyn SecretManager + Send + Sync> = Arc::new(
        SecretVaultManager::from_config(cfg).with_base_dir(config.dir().to_path_buf()),
    );
    builder.add_dyn(manager);
    Ok(())
}

/// Link-time anchor for this module's registration (see LLD-02 §2.4).
pub fn secrets_anchor() {}
```

`ensure_provider_available` / `ensure_encryption_available` inspect the autoconfigure
features at compile time (`cfg!`) and return a named `ContextError::Config` when the
runtime selection has no compiled code:

| Runtime selection | Required auto-configure/umbrella feature | Startup error when absent |
|---|---|---|
| `secrets.provider = aws` | `secrets-aws` | ``secrets: provider `aws` requires the `secrets-aws` Cargo feature`` |
| `secrets.provider = gcp` | `secrets-gcp` | ``secrets: provider `gcp` requires the `secrets-gcp` Cargo feature`` |
| `secrets.provider = azure` | `secrets-azure` | ``secrets: provider `azure` requires the `secrets-azure` Cargo feature`` |
| `secrets.provider = vault` | `secrets-vault` | ``secrets: provider `vault` requires the `secrets-vault` Cargo feature`` |
| `secrets.encryption = aead` | `secrets-memory-encryption` | ``secrets: encryption `aead` requires the `secrets-memory-encryption` Cargo feature`` |

### 4.2 Manifest features

`rust-boot-autoconfigure/Cargo.toml`:

```toml
[dependencies]
rust-boot-secrets = { workspace = true, optional = true }

[features]
secrets = ["dep:rust-boot-secrets"]
secrets-aws = ["secrets", "rust-boot-secrets/aws"]
secrets-gcp = ["secrets", "rust-boot-secrets/gcp"]
secrets-azure = ["secrets", "rust-boot-secrets/azure"]
secrets-vault = ["secrets", "rust-boot-secrets/vault"]
secrets-memory-encryption = ["secrets", "rust-boot-secrets/memory-encryption"]
```

`rust-boot-framework/Cargo.toml`:

```toml
rust-boot-secrets = { workspace = true, optional = true }

[features]
secrets = ["dep:rust-boot-secrets", "rust-boot-autoconfigure/secrets"]
secrets-aws = ["secrets", "rust-boot-autoconfigure/secrets-aws"]
secrets-gcp = ["secrets", "rust-boot-autoconfigure/secrets-gcp"]
secrets-azure = ["secrets", "rust-boot-autoconfigure/secrets-azure"]
secrets-vault = ["secrets", "rust-boot-autoconfigure/secrets-vault"]
secrets-memory-encryption = ["secrets", "rust-boot-autoconfigure/secrets-memory-encryption"]
```

`rust-boot-framework/src/lib.rs` adds the hidden link anchor (same pattern as
`AUTOCONFIGURE_CACHE`):

```rust
#[cfg(feature = "secrets")]
#[doc(hidden)]
pub static AUTOCONFIGURE_SECRETS: fn() = rust_boot_autoconfigure::secrets_anchor;
```

### 4.3 Back-off and replacement

- The module backs off if `TypeId::of::<dyn SecretManager + Send + Sync>()` is already in
  `ContextBuilder::known_types()` (or was provided by an earlier module).
- An application can supply its own implementation with
  `ContextBuilder::register_dyn::<dyn SecretManager + Send + Sync>(Arc::new(manager))`.
- In tests, `TestApp::replace_dyn::<dyn SecretManager + Send + Sync>(…)` replaces the
  default regardless of ordering (ADR-0019).
- The Azure programmatic path is:

```rust
let config = Config::load()?;
let secrets_cfg = config.extract_prefix::<SecretsConfig>("secrets")?;
let credential = azure_identity::DeveloperToolsCredential::new(None)?; // or ManagedIdentityCredential
let manager = SecretVaultManager::from_config(secrets_cfg)
    .with_base_dir(config.dir().to_path_buf())
    .with_azure_credential(credential);
let ctx = AppContext::builder()
    .config(config)
    .register_dyn::<dyn SecretManager + Send + Sync>(Arc::new(manager))
    .build()?;
```

Because `register_dyn` supplies the manager before `build()`, the `secrets` module backs off
and the default manager is never constructed. `SecretVaultLifecycle` still injects and
supervises the application-supplied manager through the same trait.

## 5. Error mapping

| Condition | Error / result | Where |
|---|---|---|
| Unknown key under `secrets:` | `ContextError::Config` | `#[config(strict)]`, autoconfigure |
| Provider selected without its feature | `ContextError::Config` naming the feature | autoconfigure `ensure_provider_available` |
| `aead` selected without `memory-encryption` | `ContextError::Config` naming the feature | autoconfigure `ensure_encryption_available` |
| Missing `secrets.aws.account-id` / `gcp.project-id` / `azure.vault-url` | `ContextError::Config` | `SecretsConfig::validate` at autoconfigure time |
| `secrets.provider = azure` without a credential | `SecretError::Config` (wrapped as `ContextError::Config`/`StartFailed` depending on when it first initializes) | `build_provider_source` |
| Required secret missing in source | `SecretError::NotFound { name }` | `require`, or `get`/refresh mapping of `DataNotFoundError` |
| Optional secret missing | `Ok(None)` | `get` |
| Source/network/encryption failure | `SecretError::Vault { source }` | `get`, `refresh`, `warm_up` |
| Non-UTF-8 value | `SecretError::NotUtf8 { name }` | `into_secret_string` |
| `warm_up` failure during startup | `ContextError::StartFailed` for `SecretVaultLifecycle` | `AppContext::start` |
| Background refresh failure | warning log; cached values remain | auto-refresh task |

No error message, log line or `Display` implementation includes secret bytes.

## 6. Testing

- **`SecretRef`**: deserialize string, mapping, flags, aliases (`secret_ref`, `name`,
  `auto_refresh`); reject unknown fields and empty name.
- **`SecretsConfig`**: defaults (`provider = env`, `encryption = none`, `eager_refresh =
  true`); strict unknown key fails; provider-specific required-field validation; feature
  mismatch yields `ContextError::Config` in autoconfigure tests.
- **`SecretVaultManager` with `secret_vault::MockSecretsSource`** (public in
  `secret-vault`): lazy initialization, `get` hit/miss, `require` `NotFound`, optional
  missing, `refresh` after mutating the mock source (rotation), `registered_refs`, non-UTF-8
  value, dynamic ref registration.
- **Base providers**: `InsecureEnvSource` with a unique env var name; `FilesSource` with a
  temp directory and relative `secrets.files.root-path` resolving against `Config::dir()`.
- **Auto-refresh**: start with a short `refresh-interval-secs` (e.g. 1), mutate the mock
  source, wait for a tick, assert the new value; stop and ensure the task is joined.
- **Auto-configuration**: default registers `dyn SecretManager`; app `register_dyn` backs
  off; `secrets.provider = aws` without `secrets-aws` is `ContextError::Config`; `aead`
  without `secrets-memory-encryption` is `ContextError::Config`; lifecycle component is
  constructed and started.
- **Encryption** (`memory-encryption` feature): AEAD vault round-trips a mock secret and
  returns the same plaintext `SecretString`.
- **Redaction**: `format!("{:?}", secret)` is `[REDACTED]`; manager/config `Debug` never
  contains a fetched value; `SecretError` messages contain only secret names.
- **Test harness**: `TestApp::new()` builds with the default env provider and no refs with
  no I/O; `replace_dyn::<dyn SecretManager + Send + Sync>` substitutes an in-memory
  manager.
- **CI matrix** (`ci.sh`): includes `-p rust-boot-secrets --all-features`,
  `-p rust-boot-autoconfigure --features secrets`,
  `-p rust-boot-framework --features secrets`, and the provider feature combinations.

No live AWS/GCP/Azure/Vault server is used in CI; integration tests against real cloud
services are `#[ignore]`d and read credentials from the environment, the same approach as
the cache providers.

## 7. Spring Boot mapping

| Spring / Spring Cloud | rust-boot / secret-vault | Status |
|---|---|---|
| `SecretManager` / `Environment` for sensitive properties | `SecretManager` (`get`/`require`) + `SecretRef` | shipped |
| `spring.config.import=configtree:` / K8s mounted secrets | `secrets.provider=files` → `FilesSource` | shipped |
| Environment variables as secrets | `secrets.provider=env` → `InsecureEnvSource` | shipped (dev only) |
| AWS Secrets Manager / GCP Secret Manager / Azure Key Vault / HashiCorp Vault | `secret-vault` sources via `secrets-*` features | shipped (feature-gated; Azure credential supplied in code) |
| `@Value("${…}")` / `@ConfigurationProperties` | `SecretRef` field in `#[config]` + async `SecretManager` lookup | shipped (no resolved `SecretString` field in v1) |
| `@ConditionalOnMissingBean(SecretManager)` | `AutoConfigureModuleDescriptor.backs_off_if_present` | shipped |
| `@RefreshScope` | periodic `refresh_only` + re-fetch; no bean replacement | shipped (snapshots) |
| `spring.cloud.vault.*` / cloud binder auto-config | `secrets.*` + `SecretVaultManager` + umbrella `secrets` feature | shipped |
| Actuator env sanitization | structural separation: secrets never enter `Config`; existing key-pattern redaction remains | shipped |
| KMS-backed encryption | `secret-vault` KMS features | deferred |

## 8. Follow-ups

1. `#[secret_ref]` field attribute / resolved `SecretString` config fields (requires an
   async pre-build phase).
2. Binary secret values (`SecretBytes`).
3. KMS envelope encryption (`aws-kms-encryption`, `gcp-kms`, `azure-kms`,
   `hashicorp-vault-transit` features).
4. Azure `azure_identity` convenience feature / config wiring.
5. Multi-source configuration over `MultipleSecretsSources` with namespaces.
6. Actuator secret metadata endpoint and health indicator.
7. `SecretVaultAutoRefresher` reuse if secret-vault exposes a shared/Arc-friendly ref registry.
8. ~~Workspace MSRV bump to `1.99` in `Cargo.toml`, README housekeeping, and CI verification.~~
   Done 2026-12-25 (ADR-0030 implementation note).
