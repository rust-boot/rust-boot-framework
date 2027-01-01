//! Shared helpers for the opt-in broker integration tests.
//!
//! Every test binary is gated by `integration-tests` plus its provider feature,
//! and returns immediately unless `RUST_BOOT_MESSAGING_IT=1` is set.

#![allow(dead_code)] // shared across several test binaries

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rust_boot_core::{Config, RequestContext};
use rust_boot_messaging::{MessageEnvelope, MessageError, MessageHandler};

/// Default timeout for asynchronous broker assertions.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Returns `true` when the caller should skip (env not opted in or provider
/// filtered out). Prints the reason so a skipped test is never silent.
pub fn skip_unless_enabled(provider: &str) -> bool {
    if std::env::var("RUST_BOOT_MESSAGING_IT").as_deref() != Ok("1") {
        eprintln!("skipping {provider} integration test: set RUST_BOOT_MESSAGING_IT=1 to run it");
        return true;
    }
    if let Ok(filter) = std::env::var("RUST_BOOT_MESSAGING_IT_PROVIDERS") {
        let filter = filter.trim();
        if !filter.is_empty()
            && !filter
                .split(',')
                .any(|p| p.trim().eq_ignore_ascii_case(provider))
        {
            eprintln!(
                "skipping {provider} integration test: not selected by RUST_BOOT_MESSAGING_IT_PROVIDERS={filter}"
            );
            return true;
        }
    }
    false
}

/// Read an env var or return the default.
pub fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// Build a deterministic isolated `Config` from YAML.
pub fn config_from_yaml(yaml: &str) -> Config {
    Config::builder()
        .no_files()
        .no_process_env()
        .no_process_args()
        .yaml_str(yaml)
        .build()
        .expect("integration test config")
}

/// Unique topic/queue/address name per call, safe across runs and tests.
pub fn unique_topic(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis();
    format!("{prefix}-{}-{millis}-{n}", std::process::id())
}

/// Poll a TCP endpoint until it accepts connections.
pub async fn wait_for_tcp(host: &str, port: u16, duration: Duration) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        match tokio::net::TcpStream::connect((host, port)).await {
            Ok(_) => return Ok(()),
            Err(err) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(format!(
                        "timed out after {:?} waiting for {host}:{port}: {err}",
                        duration
                    ));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// One message observed by [`RecordingHandler`].
#[derive(Clone, Debug)]
pub struct RecordedMessage {
    pub envelope: MessageEnvelope,
    pub correlation_id: Option<String>,
}

/// A [`MessageHandler`] that records every delivery, including the ambient
/// `RequestContext` correlation id seen inside the handler.
#[derive(Clone, Default)]
pub struct RecordingHandler {
    seen: Arc<tokio::sync::Mutex<Vec<RecordedMessage>>>,
}

impl RecordingHandler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of everything received so far.
    pub async fn messages(&self) -> Vec<RecordedMessage> {
        self.seen.lock().await.clone()
    }

    /// Number of deliveries received so far.
    pub async fn len(&self) -> usize {
        self.seen.lock().await.len()
    }

    /// Wait until at least `expected` deliveries have been recorded.
    pub async fn wait_for_count(
        &self,
        expected: usize,
        duration: Duration,
    ) -> Vec<RecordedMessage> {
        let deadline = tokio::time::Instant::now() + duration;
        loop {
            let seen = self.seen.lock().await.clone();
            if seen.len() >= expected {
                return seen;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "timed out after {:?} waiting for {expected} message(s); received {}",
                    duration,
                    seen.len()
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

#[rust_boot_messaging::async_trait]
impl MessageHandler for RecordingHandler {
    async fn handle(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
        let correlation_id = RequestContext::current().map(|ctx| ctx.correlation_id().to_string());
        self.seen.lock().await.push(RecordedMessage {
            envelope: message.clone(),
            correlation_id,
        });
        Ok(())
    }
}

/// Poll an async predicate until it returns true.
pub async fn wait_until<F, Fut>(label: &str, duration: Duration, mut predicate: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        if predicate().await {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out after {duration:?} waiting for {label}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
