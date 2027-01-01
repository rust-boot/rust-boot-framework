# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-messaging-v0.4.1...rust-boot-messaging-v0.5.0) - 2027-01-01

### Added

- add Kafka-based analytics event publishing and consumption to sample-rust-boot example
- implement Kafka real-broker integration tests and update documentation
- add messaging broker adapters and implementations for kafka, rabbitmq, amqp, pulsar, and ibm mq
- add messaging broker adapters and implementations for kafka, rabbitmq, amqp, pulsar, and ibm mq

### Other

- *(messaging)* implement integration tests for RabbitMQ, AMQP, and Pulsar, and update docs

## [0.4.1](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-messaging-v0.4.0...rust-boot-messaging-v0.4.1) - 2026-12-25

### Added

- add security audit workflow and crate documentation across workspace

### Other

- upgrade unsafe_code lint from deny to forbid across all crates

## [0.2.0](https://github.com/rust-boot/rust-boot-framework/compare/rust-boot-messaging-v0.1.0...rust-boot-messaging-v0.2.0) - 2026-12-19

### Other

- update rust-boot framework repository metadata documentation and docstrings

## [0.1.0](https://github.com/rust-boot/rust-boot-framework/releases/tag/rust-boot-messaging-v0.1.0) - 2026-12-13

### Other

- `cargo::redundant_homepage` is set to `warn` by default
- Initial commit
