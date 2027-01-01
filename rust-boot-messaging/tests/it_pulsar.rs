//! Real Apache Pulsar integration test (`pulsar` crate).
//!
//! Run with:
//!
//! ```sh
//! RUST_BOOT_MESSAGING_IT=1 cargo test -p rust-boot-messaging \
//!   --features integration-tests,pulsar --test it_pulsar -- --nocapture
//! ```
#![cfg(all(feature = "integration-tests", feature = "pulsar"))]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{
    config_from_yaml, run_conformance, skip_unless_enabled, unique_topic, wait_for_tcp,
    ConformanceSpec,
};
use rust_boot_core::Config;
use rust_boot_messaging::{AcknowledgementMode, MessageError, MessageTransport, PulsarTransport};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};

const PULSAR_PORT: u16 = 6650;

async fn start_pulsar() -> ContainerAsync<GenericImage> {
    eprintln!("starting Apache Pulsar standalone container");
    GenericImage::new("apachepulsar/pulsar", "4.0.5")
        .with_exposed_port(PULSAR_PORT.tcp())
        // The standalone startup creates `public/default` just after logging
        // "messaging service is ready"; waiting for the namespace creation line
        // avoids a topic-lookup race on the first consumer.
        .with_wait_for(WaitFor::message_on_stdout(
            "Created namespace public/default",
        ))
        .with_cmd(["bin/pulsar", "standalone"])
        .with_startup_timeout(Duration::from_secs(240))
        .start()
        .await
        .expect("failed to start Pulsar test container")
}

fn pulsar_config(
    port: u16,
    subscription: &str,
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
{dead_letter_line}  pulsar:
    service-url: "pulsar://127.0.0.1:{port}"
    subscription: "{subscription}"
    subscription-type: shared
"#
    );
    config_from_yaml(&yaml)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pulsar_broker_conformance() {
    if skip_unless_enabled("pulsar") {
        return;
    }

    let container = start_pulsar().await;
    let port = container
        .get_host_port_ipv4(PULSAR_PORT)
        .await
        .expect("Pulsar mapped port");
    wait_for_tcp("127.0.0.1", port, Duration::from_secs(60))
        .await
        .expect("Pulsar port should accept connections");

    let spec = ConformanceSpec {
        provider: "pulsar",
        port,
        group_id: unique_topic("it-pulsar"),
        acknowledgement: AcknowledgementMode::Automatic,
        max_attempts: 1,
        dead_letter: None,
    };
    run_conformance(spec, |spec| async move {
        let config = pulsar_config(
            spec.port,
            &spec.group_id,
            spec.acknowledgement,
            spec.max_attempts,
            spec.dead_letter.as_deref(),
        );
        let transport = PulsarTransport::from_config(&config).await?;
        Ok::<Arc<dyn MessageTransport>, MessageError>(Arc::new(transport))
    })
    .await;

    container.rm().await.expect("remove Pulsar container");
}
