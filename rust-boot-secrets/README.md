# rust-boot-secrets

[![crates.io](https://img.shields.io/crates/v/rust-boot-secrets.svg)](https://crates.io/crates/rust-boot-secrets)
[![docs.rs](https://img.shields.io/docsrs/rust-boot-secrets)](https://docs.rs/rust-boot-secrets)
[![CI](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/ci.yml)
[![security audit](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml/badge.svg)](https://github.com/rust-boot/rust-boot-framework/actions/workflows/audit.yml)
![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)
![MSRV](https://img.shields.io/badge/MSRV-1.99-blue.svg)
![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)

Secret management boundary backed by `secret-vault` (ADR-0030, HLD-05, LLD-11).

## What it provides

The framework owns configuration lifecycle and dependency injection; `secret-vault` (the
external crate) owns secret retrieval and secure in-memory storage. Secret values never
enter `Config`/Figment: configuration carries `SecretRef` locators, and values are fetched
asynchronously as `SecretString` through `SecretManager`.

```rust
#[rust_boot_core::config(prefix = "database")]
#[derive(serde::Deserialize)]
struct DatabaseConfig {
    host: String,
    password: SecretRef,
}

#[rust_boot_core::component]
impl DatabaseConnectionFactory {
    pub fn new(
        config: Arc<DatabaseConfig>,
        secrets: Arc<dyn SecretManager + Send + Sync>,
    ) -> Self { /* store */ }

    async fn connect(&self) -> Result<(), SecretError> {
        let password = self.secrets.require(&self.config.password).await?;
        // Expose the secret only at the driver boundary.
        Ok(())
    }
}
```

```yaml
database:
  host: postgres.internal
  password:
    secret-ref: payment-service/db-password

secrets:
  provider: env          # env (default) | files | aws | gcp | azure | vault
  encryption: none      # none (default) | aead
```

Key pieces:

- `SecretManager`, `SecretRef`, `SecretError`, `SecretsConfig`.
- `SecretVaultManager` — the `secret-vault`-backed implementation. It initializes lazily
  and runs behind `dyn SecretManager + Send + Sync`.
- `SecretVaultLifecycle` — warms up at `AppContext::start` and refreshes periodically; the
  component is registered automatically via `#[component(lifecycle)]`.
- `InMemorySecretManager` — deterministic test double, usable with `TestApp::replace_dyn`.

## Features

| Feature | What it enables |
|---|---|
| `aws` | AWS Secrets Manager provider (`secret-vault/aws-secretmanager` + `aws-sdk-secretsmanager`). |
| `gcp` | GCP Secret Manager provider (`secret-vault/gcp-secretmanager` + TLS roots). |
| `azure` | Azure Key Vault provider (`secret-vault/azure-keyvault` + `azure_core`). |
| `vault` | HashiCorp Vault provider (`secret-vault/hashicorp-vault`). |
| `memory-encryption` | RustCrypto AEAD encryption for the in-memory vault (`secret-vault/rustcrypto`). |

The default build is provider-free: env and files sources are always available.

## Install

```toml
[dependencies]
rust-boot-secrets = { version = "0.4", features = ["aws"] }
```

Or through the umbrella crate:

```toml
[dependencies]
rust-boot-framework = { version = "0.4", features = ["secrets", "secrets-aws"] }
```

## Documentation

- [API reference (docs.rs)](https://docs.rs/rust-boot-secrets)
- [rust-boot README](https://github.com/rust-boot/rust-boot-framework#readme)
- [High-level design: secret management](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/hld/05-secret-management.md)
- [Low-level design: rust-boot-secrets](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/lld/11-rust-boot-secrets.md)
- [ADR-0030: secret manager via secret-vault](https://github.com/rust-boot/rust-boot-framework/blob/main/docs/decisions/0030-secret-manager-secret-vault.md)

## License

Dual-licensed under either of

- [Apache License, Version 2.0](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/rust-boot/rust-boot-framework/blob/main/LICENSE-MIT)

at your option. SPDX identifier: `MIT OR Apache-2.0`.
