//! Configuration contract for the sample's Kafka analytics wiring.

use rust_boot_core::Config;
use rust_boot_messaging::MessagingConfig;
use sample_rust_boot::config::AppConfig;

#[test]
fn application_yml_binds_messaging_and_analytics() {
    let cfg = sample_rust_boot::config();
    let app: AppConfig = cfg.extract_prefix("app").expect("app.* binds");
    assert_eq!(app.analytics.topic, "downstream-call-events");
    assert!(app.analytics.enabled);

    let messaging: MessagingConfig = cfg.extract_prefix("messaging").expect("messaging.* binds");
    assert_eq!(messaging.kafka.brokers, vec!["localhost:9092"]);
    assert_eq!(messaging.kafka.group_id, "sample-rust-boot-analytics");
}

#[test]
fn docker_compose_env_overrides_kafka_brokers_as_a_list() {
    let cfg = Config::builder()
        .no_files()
        .no_process_env()
        .no_process_args()
        .yaml_str("messaging:\n  kafka:\n    brokers: [\"localhost:9092\"]\n")
        .env_pair("RUST_BOOT_MESSAGING__KAFKA__BROKERS", "[kafka:29092]")
        .build()
        .expect("config builds");
    let messaging: MessagingConfig = cfg.extract_prefix("messaging").expect("messaging.* binds");
    assert_eq!(messaging.kafka.brokers, vec!["kafka:29092"]);
}
