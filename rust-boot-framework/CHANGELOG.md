# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-framework-v0.4.1...rust-boot-framework-v0.5.0) - 2027-01-01

### Added

- add messaging broker adapters and implementations for kafka, rabbitmq, amqp, pulsar, and ibm mq
- add messaging broker adapters and implementations for kafka, rabbitmq, amqp, pulsar, and ibm mq
- design messgaing

## [0.4.1](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-framework-v0.4.0...rust-boot-framework-v0.4.1) - 2026-12-25

### Added

- add security audit workflow and crate documentation across workspace
- add rust-boot-secrets crate and secret management support via secret-vault

### Other

- upgrade unsafe_code lint from deny to forbid across all crates

## [0.4.0](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-framework-v0.3.0...rust-boot-framework-v0.4.0) - 2026-12-23

### Added

- add declarative cache macros and ADR-0029 documentation
- add cache abstraction crate with pluggable Moka, Redis, Valkey, and in-memory providers
- add browser session cookie authentication, session store, and CSRF protection

### Other

- Merge pull request #15 from rust-boot/feature/7-security-enhancement

## [0.3.0](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-framework-v0.2.0...rust-boot-framework-v0.3.0) - 2026-12-21

### Other

- add verified claims support and configurable claim logging to Principal and ADR-0020

## [0.2.0](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-framework-v0.1.0...rust-boot-framework-v0.2.0) - 2026-12-19

### Other

- Fix release semver feature checks
- remove mutually exclusive data starter features and simplify autoconfigure checks
- update rust-boot framework repository metadata documentation and docstrings

## [0.1.0](https://github.com/rust-boot/rust-boot-framework/releases/tag/rust-boot-framework-v0.1.0) - 2026-12-13

### Other

- docs link and ci.sh fix
- `cargo::redundant_homepage` is set to `warn` by default
- Initial commit
