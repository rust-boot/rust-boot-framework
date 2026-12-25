# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.1](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-secrets-v0.4.0...rust-boot-secrets-v0.4.1) - 2026-12-25

### Added

- add security audit workflow and crate documentation across workspace

### Other

- remove unsafe-forbidden badge from README files

## [0.4.0] - 2026-12-25

### Added

- `SecretManager`, `SecretRef`, `SecretError`, `SecretsConfig` and the `secret-vault`-backed
  `SecretVaultManager` (ADR-0030, HLD-05, LLD-11).
- `SecretVaultLifecycle` for startup warm-up, periodic refresh and shutdown.
- `InMemorySecretManager` for deterministic tests and `TestApp::replace_dyn`.
- Optional Cargo features `aws`, `gcp`, `azure`, `vault` and `memory-encryption` mapping to
  `secret-vault 3.4.0` providers and RustCrypto AEAD memory encryption.
