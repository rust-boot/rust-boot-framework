//! Real RabbitMQ integration test (AMQP 0-9-1 via `lapin`).
//!
//! Run with:
//!
//! ```sh
//! RUST_BOOT_MESSAGING_IT=1 cargo test -p rust-boot-messaging \
//!   --features integration-tests,rabbitmq --test it_rabbitmq -- --nocapture
//! ```
#![cfg(all(feature = "integration-tests", feature = "rabbitmq"))]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{
    config_from_yaml, run_conformance, skip_unless_enabled, unique_topic, wait_for_tcp,
    ConformanceSpec,
};
use rust_boot_core::Config;
use rust_boot_messaging::{AcknowledgementMode, MessageError, MessageTransport, RabbitMqTransport};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};

const RABBITMQ_PORT: u16 = 5672;

async fn start_rabbitmq() -> ContainerAsync<GenericImage> {
    eprintln!("starting RabbitMQ container");
    GenericImage::new("rabbitmq", "4")
        .with_exposed_port(RABBITMQ_PORT.tcp())
        .with_wait_for(WaitFor::message_on_stdout("Server startup complete"))
        .with_startup_timeout(Duration::from_secs(120))
        .start()
        .await
        .expect("failed to start RabbitMQ test container")
}

fn rabbitmq_config(
    port: u16,
    acknowledgement: AcknowledgementMode,
    max_attempts: u32,
    dead_letter: Option<&str>,
) -> Config {
    let ack = match acknowledgement {
        AcknowledgementMode::Automatic => "automatic",
        AcknowledgementMode::Manual => "manual",
    };
    let dead_letter_line = match dead_letter {
        Some(dest) => format!("    dead-letter-destination: \"{dest}\"\n"),
        None => String::new(),
    };
    let yaml = format!(
        r#"messaging:
  consumer:
    acknowledgement-mode: {ack}
    concurrency: 1
    retry:
      max-attempts: {max_attempts}
      initial-backoff-ms: 0
      multiplier: 1.0
      max-backoff-ms: 0
{dead_letter_line}  rabbitmq:
    uri: "amqp://guest:guest@127.0.0.1:{port}/%2f"
    exchange: ""
    exchange-kind: direct
    durable: true
    prefetch-count: 8
    requeue-on-error: true
    declare-topology: true
"#
    );
    config_from_yaml(&yaml)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rabbitmq_broker_conformance() {
    if skip_unless_enabled("rabbitmq") {
        return;
    }

    let container = start_rabbitmq().await;
    let port = container
        .get_host_port_ipv4(RABBITMQ_PORT)
        .await
        .expect("RabbitMQ mapped port");
    wait_for_tcp("127.0.0.1", port, Duration::from_secs(30))
        .await
        .expect("RabbitMQ port should accept connections");

    let spec = ConformanceSpec {
        provider: "rabbitmq",
        port,
        group_id: unique_topic("it-rabbitmq"),
        acknowledgement: AcknowledgementMode::Automatic,
        max_attempts: 1,
        dead_letter: None,
    };
    run_conformance(spec, |spec| async move {
        let config = rabbitmq_config(
            spec.port,
            spec.acknowledgement,
            spec.max_attempts,
            spec.dead_letter.as_deref(),
        );
        let transport = RabbitMqTransport::from_config(&config).await?;
        Ok::<Arc<dyn MessageTransport>, MessageError>(Arc::new(transport))
    })
    .await;

    container.rm().await.expect("remove RabbitMQ container");
}
