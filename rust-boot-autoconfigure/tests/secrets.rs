//! The auto-configured SecretManager: default registration, back-off on an
//! app-supplied manager, feature-aware startup errors, and lifecycle start/stop.

#![cfg(feature = "secrets")]

// Force-load the autoconfigure CGU so its slice entry is linked (see
// secrets_anchor docs).
#[used]
static ANCHOR: fn() = rust_boot_autoconfigure::secrets_anchor;

use std::sync::Arc;

use rust_boot_core::{async_trait, AppContext, Config, ContextError};
use rust_boot_secrets::{ExposeSecret, SecretError, SecretManager, SecretRef, SecretString};

fn config(toml: &str) -> Config {
    Config::builder()
        .no_files()
        .no_process_env()
        .no_process_args()
        .toml_str(toml)
        .build()
        .unwrap()
}

fn manager(ctx: &AppContext) -> Arc<dyn SecretManager + Send + Sync> {
    ctx.get_dyn::<dyn SecretManager + Send + Sync>()
        .expect("secrets starter registers a manager")
}

#[tokio::test]
async fn default_registers_a_manager_and_lifecycle_starts() {
    let ctx = AppContext::builder().config(config("")).build().unwrap();
    let manager = manager(&ctx);
    assert!(manager
        .get(&SecretRef::new("absent").with_required(false))
        .await
        .unwrap()
        .is_none());
    ctx.start().await.unwrap();
    ctx.stop().await.unwrap();
}

#[test]
fn config_refs_are_registered() {
    let ctx = AppContext::builder()
        .config(config("[secrets]\nrefs = [\"a\", \"b\"]"))
        .build()
        .unwrap();
    let names: Vec<String> = manager(&ctx)
        .registered_refs()
        .into_iter()
        .map(|r| r.name().to_string())
        .collect();
    assert_eq!(names, vec!["a", "b"]);
}

struct AppManager;

#[async_trait]
impl SecretManager for AppManager {
    async fn get(&self, _secret_ref: &SecretRef) -> Result<Option<SecretString>, SecretError> {
        Ok(Some(SecretString::new("from-app".into())))
    }

    async fn refresh(&self) -> Result<(), SecretError> {
        Ok(())
    }
}

#[tokio::test]
async fn app_registered_manager_backs_the_module_off() {
    let ctx = AppContext::builder()
        .config(config(""))
        .register_dyn::<dyn SecretManager + Send + Sync>(Arc::new(AppManager))
        .build()
        .unwrap();
    let value = manager(&ctx)
        .require(&SecretRef::new("anything"))
        .await
        .unwrap();
    assert_eq!(value.expose_secret(), "from-app");
    ctx.start().await.unwrap();
    ctx.stop().await.unwrap();
}

#[test]
fn strict_config_rejects_unknown_keys() {
    let err = AppContext::builder()
        .config(config("[secrets]\nbogus = true"))
        .build()
        .unwrap_err();
    assert!(matches!(err, ContextError::Config { .. }), "{err}");
    assert!(err.to_string().contains("bogus"), "{err}");
}

#[cfg(not(feature = "secrets-aws"))]
#[test]
fn aws_without_the_feature_is_a_startup_error() {
    let err = AppContext::builder()
        .config(config("[secrets]\nprovider = \"aws\""))
        .build()
        .unwrap_err();
    match err {
        ContextError::Config { reason } => assert!(reason.contains("secrets-aws"), "{reason}"),
        other => panic!("expected Config error, got {other:?}"),
    }
}

#[cfg(feature = "secrets-aws")]
#[test]
fn aws_requires_account_id() {
    let err = AppContext::builder()
        .config(config("[secrets]\nprovider = \"aws\""))
        .build()
        .unwrap_err();
    assert!(matches!(err, ContextError::Config { .. }), "{err}");
    assert!(err.to_string().contains("account-id"), "{err}");
}

#[cfg(not(feature = "secrets-memory-encryption"))]
#[test]
fn aead_without_the_feature_is_a_startup_error() {
    let err = AppContext::builder()
        .config(config("[secrets]\nencryption = \"aead\""))
        .build()
        .unwrap_err();
    match err {
        ContextError::Config { reason } => {
            assert!(reason.contains("secrets-memory-encryption"), "{reason}")
        }
        other => panic!("expected Config error, got {other:?}"),
    }
}
