# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.1](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-autoconfigure-v0.4.0...rust-boot-autoconfigure-v0.4.1) - 2026-12-25

### Added

- add security audit workflow and crate documentation across workspace
- add rust-boot-secrets crate and secret management support via secret-vault

### Other

- remove unsafe-forbidden badge from README files

## [0.4.0](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-autoconfigure-v0.3.0...rust-boot-autoconfigure-v0.4.0) - 2026-12-23

### Added

- add cache abstraction crate with pluggable Moka, Redis, Valkey, and in-memory providers
- add ADR-0027 for named downstream clients with TLS material and base URLs
- add incoming request deadline and named http clients transport config

## [0.2.0](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-autoconfigure-v0.1.0...rust-boot-autoconfigure-v0.2.0) - 2026-12-19

### Other

- Fix release semver feature checks
- remove mutually exclusive data starter features and simplify autoconfigure checks
- update rust-boot framework repository metadata documentation and docstrings

## [0.1.0](https://github.com/rust-boot/rust-boot-framework/releases/tag/rust-boot-autoconfigure-v0.1.0) - 2026-12-13

### Other

- `cargo::redundant_homepage` is set to `warn` by default
- Initial commit
