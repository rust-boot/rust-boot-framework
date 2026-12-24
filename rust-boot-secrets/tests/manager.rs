//! Integration tests for the public `rust-boot-secrets` boundary (ADR-0030).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rust_boot_core::{ExposeSecret, Lifecycle};
use rust_boot_secrets::{
    FilesSourceConfig, SecretEncryption, SecretError, SecretManager, SecretProvider, SecretRef,
    SecretVaultLifecycle, SecretVaultManager, SecretsConfig,
};
use secret_vault::{MockSecretsSource, SecretName, SecretVaultRef};
use secret_vault_value::SecretValue;

fn vault_ref(name: &str) -> SecretVaultRef {
    SecretVaultRef::new(SecretName::new(name.to_string()))
}

fn mock_source(entries: &[(&str, &str)]) -> MockSecretsSource {
    MockSecretsSource::new(
        entries
            .iter()
            .map(|(name, value)| (vault_ref(name), SecretValue::from(*value)))
            .collect(),
    )
}

fn manager_with_source(source: MockSecretsSource) -> SecretVaultManager {
    SecretVaultManager::from_config(SecretsConfig::default()).with_source(Arc::new(source))
}

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rust-boot-secrets-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn get_and_require_read_from_the_source() {
    let source = mock_source(&[("db/user", "app"), ("db/password", "s3cret")]);
    let manager = manager_with_source(source);

    let password = manager
        .require(&SecretRef::new("db/password"))
        .await
        .unwrap();
    assert_eq!(password.expose_secret(), "s3cret");
    assert_eq!(manager.registered_refs().len(), 1);
    assert_eq!(manager.registered_refs()[0].name(), "db/password");

    let dbg = format!("{password:?}");
    assert!(!dbg.contains("s3cret"), "secret leaked in Debug: {dbg}");
}

#[tokio::test]
async fn missing_required_is_not_found_and_optional_is_none() {
    let manager = manager_with_source(mock_source(&[]));

    let err = manager
        .require(&SecretRef::new("missing"))
        .await
        .unwrap_err();
    assert!(matches!(err, SecretError::NotFound { ref name } if name == "missing"));

    let none = manager
        .get(&SecretRef::new("missing-optional").with_required(false))
        .await
        .unwrap();
    assert!(none.is_none());
}

#[tokio::test]
async fn non_utf8_value_is_a_named_not_utf8_error() {
    let source = MockSecretsSource::new(vec![(
        vault_ref("binary"),
        SecretValue::new(vec![0xff, 0xfe]),
    )]);
    let manager = manager_with_source(source);

    let err = manager.get(&SecretRef::new("binary")).await.unwrap_err();
    assert!(matches!(err, SecretError::NotUtf8 { ref name } if name == "binary"));
    assert!(!err.to_string().contains("binary ="));
}

#[tokio::test]
async fn files_provider_resolves_relative_root_against_base_dir() {
    let base = tmp_dir("files");
    let root = base.join("secrets");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("db-password"), "from-file").unwrap();

    let config = SecretsConfig {
        provider: SecretProvider::Files,
        files: FilesSourceConfig {
            root_path: Some(PathBuf::from("secrets")),
        },
        ..SecretsConfig::default()
    };
    let manager = SecretVaultManager::from_config(config).with_base_dir(&base);

    let value = manager
        .require(&SecretRef::new("db-password"))
        .await
        .unwrap();
    assert_eq!(value.expose_secret(), "from-file");

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn refresh_observes_a_rotated_value() {
    let mut shared = mock_source(&[("api/token", "v1")]);
    let manager = manager_with_source(shared.clone());

    let first = manager.require(&SecretRef::new("api/token")).await.unwrap();
    assert_eq!(first.expose_secret(), "v1");

    shared.add(vault_ref("api/token"), SecretValue::from("v2"));
    manager.refresh().await.unwrap();

    let second = manager.require(&SecretRef::new("api/token")).await.unwrap();
    assert_eq!(second.expose_secret(), "v2");
}

#[tokio::test]
async fn auto_refresh_reloads_refs_marked_auto_refresh() {
    let registered = vault_ref("api/token").with_auto_refresh(true);
    let mut shared = MockSecretsSource::new(vec![(registered, SecretValue::from("v1"))]);
    let config = SecretsConfig {
        refs: vec![SecretRef::new("api/token").with_auto_refresh(true)],
        refresh_interval_secs: Some(1),
        eager_refresh: false,
        ..SecretsConfig::default()
    };
    let manager = SecretVaultManager::from_config(config).with_source(Arc::new(shared.clone()));

    let first = manager.require(&SecretRef::new("api/token")).await.unwrap();
    assert_eq!(first.expose_secret(), "v1");

    shared.add(
        vault_ref("api/token").with_auto_refresh(true),
        SecretValue::from("v2"),
    );

    manager.start_auto_refresh().await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let current = manager.require(&SecretRef::new("api/token")).await.unwrap();
        if current.expose_secret() == "v2" {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "auto refresh did not observe v2 (still {})",
            current.expose_secret()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    manager.stop_auto_refresh().await;
}

#[cfg(feature = "memory-encryption")]
#[tokio::test]
async fn aead_encryption_roundtrips() {
    let source = mock_source(&[("db/password", "s3cret")]);
    let config = SecretsConfig {
        encryption: SecretEncryption::Aead,
        ..SecretsConfig::default()
    };
    let manager = SecretVaultManager::from_config(config).with_source(Arc::new(source));

    let value = manager
        .require(&SecretRef::new("db/password"))
        .await
        .unwrap();
    assert_eq!(value.expose_secret(), "s3cret");
}

#[cfg(not(feature = "memory-encryption"))]
#[tokio::test]
async fn aead_without_the_feature_is_a_config_error() {
    let source = mock_source(&[("db/password", "s3cret")]);
    let config = SecretsConfig {
        encryption: SecretEncryption::Aead,
        ..SecretsConfig::default()
    };
    let manager = SecretVaultManager::from_config(config).with_source(Arc::new(source));

    let err = manager
        .require(&SecretRef::new("db/password"))
        .await
        .unwrap_err();
    assert!(matches!(err, SecretError::Config { .. }), "{err}");
    assert!(
        err.to_string().contains("secrets-memory-encryption"),
        "{err}"
    );
}

#[tokio::test]
async fn test_app_replace_dyn_substitutes_the_manager() {
    let manager = Arc::new(rust_boot_secrets::InMemorySecretManager::with_secrets([(
        SecretRef::new("db/password"),
        rust_boot_core::SecretString::new("from-test".to_string().into_boxed_str()),
    )]));
    let ctx = rust_boot_test::TestApp::new()
        .replace_dyn::<dyn SecretManager + Send + Sync>(manager)
        .build()
        .unwrap();

    let dyn_manager = ctx
        .get_dyn::<dyn SecretManager + Send + Sync>()
        .expect("replace_dyn supplies the manager");
    let value = dyn_manager
        .require(&SecretRef::new("db/password"))
        .await
        .unwrap();
    assert_eq!(value.expose_secret(), "from-test");

    ctx.start().await.unwrap();
    ctx.stop().await.unwrap();
}

#[tokio::test]
async fn lifecycle_warms_up_and_stops_the_refresher() {
    let source = mock_source(&[("db/password", "s3cret")]);
    let manager = Arc::new(
        SecretVaultManager::from_config(SecretsConfig {
            refs: vec![SecretRef::new("db/password")],
            ..SecretsConfig::default()
        })
        .with_source(Arc::new(source)),
    );
    let dyn_manager: Arc<dyn SecretManager + Send + Sync> = manager.clone();

    let lifecycle = SecretVaultLifecycle::new(dyn_manager);
    lifecycle.start().await.unwrap();

    let value = manager
        .require(&SecretRef::new("db/password"))
        .await
        .unwrap();
    assert_eq!(value.expose_secret(), "s3cret");

    lifecycle.stop().await.unwrap();
}
