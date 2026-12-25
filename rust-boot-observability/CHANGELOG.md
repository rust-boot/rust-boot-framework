# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.1](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-observability-v0.4.0...rust-boot-observability-v0.4.1) - 2026-12-25

### Added

- add security audit workflow and crate documentation across workspace

### Other

- remove unsafe-forbidden badge from README files

## [0.2.0](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-observability-v0.1.0...rust-boot-observability-v0.2.0) - 2026-12-19

### Added

- implement config-driven log formatting with patterns

### Other

- update rust-boot framework repository metadata documentation and docstrings
- fix broken intra-doc link in format module documentation

### Added

- Config-driven log line formatting (ADR-0021, LLD-08 §6):
  `observability.log-format` (`full|compact|pretty|json|pattern`) and
  `observability.log-pattern` (log4j subset), with `PatternFormat` as the
  `FormatEvent` seam. Unknown pattern tokens fail startup
  (`ObservabilityError::BadPattern`); `json_logs` remains a back-compat alias.
  The example binaries now bind `observability.*` from `application.yml`.

## [0.1.0](https://github.com/rust-boot/rust-boot-framework/releases/tag/rust-boot-observability-v0.1.0) - 2026-12-13

### Other

- docs link and ci.sh fix
- `cargo::redundant_homepage` is set to `warn` by default
- Initial commit
