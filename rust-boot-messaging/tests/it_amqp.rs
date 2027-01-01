//! Real AMQP 1.0 integration test (`fe2o3-amqp` against ActiveMQ Artemis;
//! the `activemq` feature uses the same adapter).
//!
//! Run with:
//!
//! ```sh
//! RUST_BOOT_MESSAGING_IT=1 cargo test -p rust-boot-messaging \
//!   --features integration-tests,amqp --test it_amqp -- --nocapture
//! ```
#![cfg(all(feature = "integration-tests", feature = "amqp"))]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{
    config_from_yaml, run_conformance, skip_unless_enabled, unique_topic, wait_for_tcp,
    ConformanceSpec,
};
use rust_boot_core::Config;
use rust_boot_messaging::{AcknowledgementMode, AmqpTransport, MessageError, MessageTransport};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};

const ARTEMIS_AMQP_PORT: u16 = 5672;
const ARTEMIS_USER: &str = "artemis";
const ARTEMIS_PASSWORD: &str = "artemis";

async fn start_artemis() -> ContainerAsync<GenericImage> {
    eprintln!("starting ActiveMQ Artemis container (AMQP 1.0)");
    GenericImage::new("apache/activemq-artemis", "2.44.0")
        .with_exposed_port(ARTEMIS_AMQP_PORT.tcp())
        .with_wait_for(WaitFor::message_on_stdout("Server is now active"))
        .with_startup_timeout(Duration::from_secs(120))
        .with_env_var("ARTEMIS_USER", ARTEMIS_USER)
        .with_env_var("ARTEMIS_PASSWORD", ARTEMIS_PASSWORD)
        .start()
        .await
        .expect("failed to start ActiveMQ Artemis test container")
}

fn amqp_config(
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
{dead_letter_line}  amqp:
    url: "amqp://{user}:{password}@127.0.0.1:{port}"
    container-id: "rust-boot-messaging-it"
    credit: 100
    settle-on-error: release
"#,
        user = ARTEMIS_USER,
        password = ARTEMIS_PASSWORD,
    );
    config_from_yaml(&yaml)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn amqp_broker_conformance() {
    if skip_unless_enabled("amqp") {
        return;
    }

    let container = start_artemis().await;
    let port = container
        .get_host_port_ipv4(ARTEMIS_AMQP_PORT)
        .await
        .expect("Artemis AMQP mapped port");
    wait_for_tcp("127.0.0.1", port, Duration::from_secs(30))
        .await
        .expect("Artemis AMQP port should accept connections");

    let spec = ConformanceSpec {
        provider: "amqp",
        port,
        group_id: unique_topic("it-amqp"),
        acknowledgement: AcknowledgementMode::Automatic,
        max_attempts: 1,
        dead_letter: None,
    };
    run_conformance(spec, |spec| async move {
        let config = amqp_config(
            spec.port,
            spec.acknowledgement,
            spec.max_attempts,
            spec.dead_letter.as_deref(),
        );
        let transport = AmqpTransport::from_config(&config).await?;
        Ok::<Arc<dyn MessageTransport>, MessageError>(Arc::new(transport))
    })
    .await;

    container
        .rm()
        .await
        .expect("remove ActiveMQ Artemis container");
}
