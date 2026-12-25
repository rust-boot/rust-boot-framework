//! Optional Confluent Schema Registry helpers (feature `kafka-schema-registry`).
//!
//! The Kafka adapter itself carries raw bytes/JSON; applications that use
//! Confluent Schema Registry framing can build `SrSettings` here and pair it
//! with `schema_registry_converter::{AvroEncoder, AvroDecoder}` on the
//! `MessageEnvelope` payload.

use std::time::Duration;

use rust_boot_core::ExposeSecret;
use schema_registry_converter::async_impl::schema_registry::SrSettings;

use crate::config::{config_error, SchemaRegistryConfig};
use crate::envelope::MessageError;

/// Build `SrSettings` from `messaging.kafka.schema-registry.*`.
pub fn build_settings(config: &SchemaRegistryConfig) -> Result<SrSettings, MessageError> {
    config.validate().map_err(config_error)?;
    let mut builder = SrSettings::new_builder(config.url.clone());
    match (&config.username, &config.password) {
        (Some(username), Some(password)) => {
            builder.set_basic_authorization(username, Some(password.expose_secret()));
        }
        (Some(username), None) => {
            builder.set_basic_authorization(username, None);
        }
        _ => {}
    }
    builder.set_timeout(Duration::from_millis(config.timeout_ms.max(1)));
    builder
        .build()
        .map_err(|err| config_error(format!("messaging.kafka.schema-registry: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_url_is_a_config_error() {
        let err = build_settings(&SchemaRegistryConfig::default()).unwrap_err();
        assert!(matches!(err, MessageError::Config(_)));
        assert!(err.to_string().contains("schema-registry.url"));
    }

    #[test]
    fn settings_build_with_basic_auth_and_timeout() {
        let cfg = SchemaRegistryConfig {
            url: "http://localhost:8081".into(),
            username: Some("user".into()),
            password: Some("pass".into()),
            timeout_ms: 500,
        };
        let settings = build_settings(&cfg).unwrap();
        let debug = format!("{settings:?}");
        assert!(!debug.contains("pass"), "{debug}");
    }
}
