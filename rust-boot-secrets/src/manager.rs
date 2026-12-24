//! The `SecretManager` boundary and its `secret-vault`-backed default
//! implementation (ADR-0030 §4, LLD-11 §2.2, §3).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rust_boot_core::SecretString;
use secret_vault::errors::SecretVaultError;
use secret_vault::{Secret, SecretVaultBuilder, SecretVaultRef, SecretVaultView, SecretsSource};
use tokio::sync::{watch, OnceCell, RwLock};

use crate::config::SecretsConfig;
use crate::error::SecretError;
use crate::secret::SecretRef;
use crate::source::{build_encryption, build_provider_source, FrameworkVault, SharedSource};

/// Runtime retrieval of secrets.
///
/// Registered as `Arc<dyn SecretManager + Send + Sync>`. The default
/// implementation is [`SecretVaultManager`]; an application may register its
/// own (the auto-configuration then backs off).
///
/// Values are returned as `rust_boot_core::SecretString` snapshots: redacted in
/// `Debug`/`Display`, zeroized on drop, never `Serialize`. A rotation is
/// visible on the next `get`/`require`, not by mutating an already-returned
/// value.
#[async_trait]
pub trait SecretManager: Send + Sync {
    /// Look up a secret. `Ok(None)` means "not present and not required".
    async fn get(&self, secret_ref: &SecretRef) -> Result<Option<SecretString>, SecretError>;

    /// Look up a secret, failing with [`SecretError::NotFound`] when absent.
    async fn require(&self, secret_ref: &SecretRef) -> Result<SecretString, SecretError> {
        self.get(secret_ref)
            .await?
            .ok_or_else(|| SecretError::NotFound {
                name: secret_ref.name().to_string(),
            })
    }

    /// Refresh every registered reference from the configured source.
    async fn refresh(&self) -> Result<(), SecretError>;

    /// Fail-fast initial load (called by
    /// [`SecretVaultLifecycle`](crate::SecretVaultLifecycle) during
    /// `Lifecycle::start`).
    async fn warm_up(&self) -> Result<(), SecretError> {
        Ok(())
    }

    /// Start the periodic refresher, if configured.
    async fn start_auto_refresh(&self) -> Result<(), SecretError> {
        Ok(())
    }

    /// Stop and await the periodic refresher.
    async fn stop_auto_refresh(&self) {}

    /// References currently known to the manager (config refs plus lazily
    /// requested ones).
    fn registered_refs(&self) -> Vec<SecretRef> {
        Vec::new()
    }
}

/// One periodic refresh task.
struct RefreshTask {
    shutdown: watch::Sender<bool>,
    handle: tokio::task::JoinHandle<()>,
}

impl RefreshTask {
    async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.handle.await;
    }
}

/// The lazily-built vault and the references registered with it.
struct VaultHandle {
    vault: RwLock<FrameworkVault>,
    refs: Mutex<Vec<SecretRef>>,
    /// Serializes source refreshes and registration of new references so the
    /// same missing secret is not fetched by two tasks at once.
    refresh_lock: tokio::sync::Mutex<()>,
}

/// Default [`SecretManager`] backed by `secret-vault`.
///
/// Construction is synchronous and does no I/O. The source and vault are built
/// lazily on the first async operation (`get`, `require`, `refresh`,
/// `warm_up`, or the auto-refresher), so the type fits
/// `AutoConfigureFn = fn(&mut ContextBuilder, &Config)` even for cloud sources
/// whose constructors are async.
pub struct SecretVaultManager {
    config: SecretsConfig,
    base_dir: PathBuf,
    preset_source: Option<Arc<dyn SecretsSource + Send + Sync>>,
    #[cfg(feature = "azure")]
    azure_credential: Option<Arc<dyn azure_core::credentials::TokenCredential>>,
    state: OnceCell<Arc<VaultHandle>>,
    refresher: tokio::sync::Mutex<Option<RefreshTask>>,
}

impl SecretVaultManager {
    /// Build from `secrets.*`; the source/vault are created on first async use.
    #[must_use]
    pub fn from_config(config: SecretsConfig) -> Self {
        Self {
            config,
            base_dir: PathBuf::from("."),
            preset_source: None,
            #[cfg(feature = "azure")]
            azure_credential: None,
            state: OnceCell::new(),
            refresher: tokio::sync::Mutex::new(None),
        }
    }

    /// Resolve relative `secrets.files.root-path` against `dir` (normally
    /// `Config::dir()`).
    #[must_use]
    pub fn with_base_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.base_dir = dir.into();
        self
    }

    /// Advanced: use an already-constructed `secret-vault` source instead of
    /// `secrets.provider`.
    #[must_use]
    pub fn with_source(mut self, source: Arc<dyn SecretsSource + Send + Sync>) -> Self {
        self.preset_source = Some(source);
        self
    }

    /// Advanced: supply the `TokenCredential` required by the Azure Key Vault
    /// source (feature `azure`).
    #[cfg(feature = "azure")]
    #[must_use]
    pub fn with_azure_credential(
        mut self,
        credential: Arc<dyn azure_core::credentials::TokenCredential>,
    ) -> Self {
        self.azure_credential = Some(credential);
        self
    }

    /// The configuration this manager was built from.
    #[must_use]
    pub fn config(&self) -> &SecretsConfig {
        &self.config
    }

    async fn build_source(&self) -> Result<Arc<dyn SecretsSource + Send + Sync>, SecretError> {
        #[cfg(feature = "azure")]
        {
            build_provider_source(&self.config, &self.base_dir, self.azure_credential.as_ref())
                .await
        }
        #[cfg(not(feature = "azure"))]
        {
            build_provider_source(&self.config, &self.base_dir).await
        }
    }

    async fn ensure_vault(&self) -> Result<&Arc<VaultHandle>, SecretError> {
        self.state
            .get_or_try_init(|| async {
                self.config.validate()?;
                let source = match &self.preset_source {
                    Some(source) => source.clone(),
                    None => self.build_source().await?,
                };
                let encryption = build_encryption(self.config.encryption)?;
                let mut vault = SecretVaultBuilder::with_source(SharedSource(source))
                    .with_encryption(encryption)
                    .build()
                    .map_err(SecretError::vault)?;

                let refs = dedup_refs(&self.config.refs);
                for secret_ref in &refs {
                    secret_ref.validate()?;
                    vault.add_secret_ref(&secret_ref.to_vault_ref());
                }

                Ok(Arc::new(VaultHandle {
                    vault: RwLock::new(vault),
                    refs: Mutex::new(refs),
                    refresh_lock: tokio::sync::Mutex::new(()),
                }))
            })
            .await
    }

    async fn refresh_all_unlocked(&self, handle: &VaultHandle) -> Result<(), SecretError> {
        let vault = handle.vault.read().await;
        vault.refresh().await.map_err(SecretError::vault)?;
        Ok(())
    }
}

#[async_trait]
impl SecretManager for SecretVaultManager {
    async fn get(&self, secret_ref: &SecretRef) -> Result<Option<SecretString>, SecretError> {
        secret_ref.validate()?;
        let handle = self.ensure_vault().await?;
        let vault_ref = secret_ref.to_vault_ref();

        // Fast path: already cached (or already loaded by another task).
        if let Some(secret) = read_registered(handle, &vault_ref, secret_ref.name()).await? {
            return Ok(Some(secret));
        }

        // Slow path: serialize loads/registrations.
        let _loading = handle.refresh_lock.lock().await;

        if let Some(secret) = read_registered(handle, &vault_ref, secret_ref.name()).await? {
            return Ok(Some(secret));
        }

        let needs_registration = {
            let refs = handle.refs.lock().unwrap_or_else(|e| e.into_inner());
            !refs.iter().any(|r| r.key() == secret_ref.key())
        };
        if needs_registration {
            {
                let mut vault = handle.vault.write().await;
                vault.add_secret_ref(&vault_ref);
            }
            let mut refs = handle.refs.lock().unwrap_or_else(|e| e.into_inner());
            if !refs.iter().any(|r| r.key() == secret_ref.key()) {
                refs.push(secret_ref.clone());
            }
        }

        let refresh_result = {
            let vault = handle.vault.read().await;
            vault.refresh_only_not_present().await.map(|_| ())
        };
        if let Err(err) = refresh_result {
            // Do not let a failed lazy registration poison later requests for
            // unrelated secrets: roll back a ref this call added.
            if needs_registration {
                {
                    let mut vault = handle.vault.write().await;
                    vault.remove_secret_ref(&vault_ref.key);
                }
                let mut refs = handle.refs.lock().unwrap_or_else(|e| e.into_inner());
                refs.retain(|r| r.key() != secret_ref.key());
            }
            return Err(map_vault_error(err, secret_ref.name()));
        }

        read_registered(handle, &vault_ref, secret_ref.name()).await
    }

    async fn refresh(&self) -> Result<(), SecretError> {
        let handle = self.ensure_vault().await?;
        let _guard = handle.refresh_lock.lock().await;
        self.refresh_all_unlocked(handle).await
    }

    async fn warm_up(&self) -> Result<(), SecretError> {
        let handle = self.ensure_vault().await?;
        if self.config.eager_refresh && !self.config.refs.is_empty() {
            let _guard = handle.refresh_lock.lock().await;
            self.refresh_all_unlocked(handle).await?;
        }
        Ok(())
    }

    async fn start_auto_refresh(&self) -> Result<(), SecretError> {
        let Some(interval_secs) = self.config.refresh_interval_secs else {
            return Ok(());
        };
        if interval_secs == 0 {
            return Ok(());
        }

        let previous = self.refresher.lock().await.take();
        if let Some(previous) = previous {
            previous.stop().await;
        }

        let handle = self.ensure_vault().await?.clone();
        let (shutdown, mut stop) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // tokio::time::interval's first tick is immediate; consume it so the
            // first background refresh happens after one interval (mirrors
            // secret-vault's SecretVaultAutoRefresher).
            ticker.tick().await;

            loop {
                tokio::select! {
                    _ = stop.changed() => break,
                    _ = ticker.tick() => {
                        let _guard = handle.refresh_lock.lock().await;
                        let vault = handle.vault.read().await;
                        if let Err(err) = vault.refresh_only(|r| r.auto_refresh).await {
                            tracing::warn!(
                                target: "rust_boot::secrets",
                                error = %err,
                                "secret auto-refresh failed"
                            );
                        }
                    }
                }
            }
        });

        *self.refresher.lock().await = Some(RefreshTask {
            shutdown,
            handle: task,
        });
        Ok(())
    }

    async fn stop_auto_refresh(&self) {
        let task = self.refresher.lock().await.take();
        if let Some(task) = task {
            task.stop().await;
        }
    }

    fn registered_refs(&self) -> Vec<SecretRef> {
        match self.state.get() {
            Some(handle) => handle
                .refs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            None => dedup_refs(&self.config.refs),
        }
    }
}

fn dedup_refs(refs: &[SecretRef]) -> Vec<SecretRef> {
    let mut seen = HashSet::with_capacity(refs.len());
    let mut out = Vec::with_capacity(refs.len());
    for secret_ref in refs {
        if seen.insert(secret_ref.key()) {
            out.push(secret_ref.clone());
        }
    }
    out
}

async fn read_registered(
    handle: &VaultHandle,
    vault_ref: &SecretVaultRef,
    name: &str,
) -> Result<Option<SecretString>, SecretError> {
    let vault = handle.vault.read().await;
    match vault.get_secret_by_ref(vault_ref).await {
        Ok(Some(secret)) => into_secret_string(secret, name).map(Some),
        Ok(None) => Ok(None),
        Err(err) => Err(map_vault_error(err, name)),
    }
}

fn map_vault_error(err: SecretVaultError, name: &str) -> SecretError {
    match err {
        SecretVaultError::DataNotFoundError(_) => SecretError::NotFound {
            name: name.to_string(),
        },
        other => SecretError::Vault {
            source: Box::new(other),
        },
    }
}

fn into_secret_string(secret: Secret, name: &str) -> Result<SecretString, SecretError> {
    let text = secret
        .value
        .sensitive_value_to_str()
        .map_err(|_| SecretError::NotUtf8 {
            name: name.to_string(),
        })?;
    Ok(SecretString::new(text.to_string().into_boxed_str()))
}
