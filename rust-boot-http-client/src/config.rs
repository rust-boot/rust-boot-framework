//! `HttpClientSettings` — the transport attributes bound from
//! `http-client.*` (ADR-0026).
//!
//! One struct is reused in two places: the top-level `http-client.*` section
//! (default client **and** the base for every named client) and each
//! `http-client.clients.<name>.*` entry. Field names are snake_case (the
//! primary serde key, so env overrides keep working: `TIMEOUT_MS`), with
//! kebab-case aliases for YAML/TOML.

use std::time::Duration;

use crate::client::{BootHttpClientBuilder, HttpVersion};

/// Transport attributes for one outbound client.
///
/// Duration fields are milliseconds and **`0` means "unset"** (the
/// reqwest/default value applies) so a zero can never produce an
/// immediate-fire timeout by accident. Non-duration fields (`max-redirects`,
/// `max-retries`, `pool-max-idle-per-host`, …) treat `0` as meaningful.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpClientSettings {
    /// End-to-end request timeout (connect → body finished).
    #[serde(alias = "timeout-ms")]
    pub timeout_ms: Option<u64>,
    /// Connection-establishment timeout.
    #[serde(alias = "connect-timeout-ms")]
    pub connect_timeout_ms: Option<u64>,
    /// Per-read timeout (resets after each successful read).
    #[serde(alias = "read-timeout-ms")]
    pub read_timeout_ms: Option<u64>,
    /// Idle keep-alive socket cap in the connection pool.
    #[serde(alias = "pool-idle-timeout-ms")]
    pub pool_idle_timeout_ms: Option<u64>,
    /// HTTP/2 keep-alive ping acknowledgement timeout.
    #[serde(alias = "http2-keep-alive-timeout-ms")]
    pub http2_keep_alive_timeout_ms: Option<u64>,
    /// Maximum idle connections per host.
    #[serde(alias = "pool-max-idle-per-host")]
    pub pool_max_idle_per_host: Option<usize>,
    /// `SO_KEEPALIVE` duration.
    #[serde(alias = "tcp-keepalive-ms")]
    pub tcp_keepalive_ms: Option<u64>,
    /// `SO_KEEPALIVE` probe interval.
    #[serde(alias = "tcp-keepalive-interval-ms")]
    pub tcp_keepalive_interval_ms: Option<u64>,
    /// `SO_KEEPALIVE` probe retries.
    #[serde(alias = "tcp-keepalive-retries")]
    pub tcp_keepalive_retries: Option<u32>,
    /// `TCP_NODELAY` on sockets.
    #[serde(alias = "tcp-nodelay")]
    pub tcp_nodelay: Option<bool>,
    /// HTTP/2 keep-alive ping interval.
    #[serde(alias = "http2-keep-alive-interval-ms")]
    pub http2_keep_alive_interval_ms: Option<u64>,
    /// Whether HTTP/2 keep-alive applies while idle.
    #[serde(alias = "http2-keep-alive-while-idle")]
    pub http2_keep_alive_while_idle: Option<bool>,
    /// Protocol selection (`auto` | `http1` | `http2`).
    #[serde(alias = "http-version")]
    pub http_version: Option<HttpVersion>,
    /// Redirect cap; `0` disables redirects.
    #[serde(alias = "max-redirects")]
    pub max_redirects: Option<u32>,
    /// Whether reqwest sets `Referer` automatically.
    pub referer: Option<bool>,
    /// `User-Agent` override.
    #[serde(alias = "user-agent")]
    pub user_agent: Option<String>,
    /// Framework transport-retry count (idempotent requests only).
    #[serde(alias = "max-retries")]
    pub max_retries: Option<u32>,
    /// First retry delay; doubles per attempt, capped at 2 s.
    #[serde(alias = "retry-base-delay-ms")]
    pub retry_base_delay_ms: Option<u64>,
}

/// `0` = unset for duration keys (ADR-0026 §1).
fn duration(ms: Option<u64>) -> Option<Duration> {
    ms.filter(|ms| *ms > 0).map(Duration::from_millis)
}

impl HttpClientSettings {
    /// Per-field override: `self` wins, `base` fills the gaps. An unset field
    /// is inherited, never reset to the reqwest default.
    #[must_use]
    pub fn merged_over(&self, base: &Self) -> Self {
        Self {
            timeout_ms: self.timeout_ms.or(base.timeout_ms),
            connect_timeout_ms: self.connect_timeout_ms.or(base.connect_timeout_ms),
            read_timeout_ms: self.read_timeout_ms.or(base.read_timeout_ms),
            pool_idle_timeout_ms: self.pool_idle_timeout_ms.or(base.pool_idle_timeout_ms),
            http2_keep_alive_timeout_ms: self
                .http2_keep_alive_timeout_ms
                .or(base.http2_keep_alive_timeout_ms),
            pool_max_idle_per_host: self.pool_max_idle_per_host.or(base.pool_max_idle_per_host),
            tcp_keepalive_ms: self.tcp_keepalive_ms.or(base.tcp_keepalive_ms),
            tcp_keepalive_interval_ms: self
                .tcp_keepalive_interval_ms
                .or(base.tcp_keepalive_interval_ms),
            tcp_keepalive_retries: self.tcp_keepalive_retries.or(base.tcp_keepalive_retries),
            tcp_nodelay: self.tcp_nodelay.or(base.tcp_nodelay),
            http2_keep_alive_interval_ms: self
                .http2_keep_alive_interval_ms
                .or(base.http2_keep_alive_interval_ms),
            http2_keep_alive_while_idle: self
                .http2_keep_alive_while_idle
                .or(base.http2_keep_alive_while_idle),
            http_version: self.http_version.or(base.http_version),
            max_redirects: self.max_redirects.or(base.max_redirects),
            referer: self.referer.or(base.referer),
            user_agent: self.user_agent.clone().or_else(|| base.user_agent.clone()),
            max_retries: self.max_retries.or(base.max_retries),
            retry_base_delay_ms: self.retry_base_delay_ms.or(base.retry_base_delay_ms),
        }
    }

    /// Push every set field onto the builder. Unset fields leave the builder
    /// (and therefore reqwest) at its default.
    #[must_use]
    pub fn apply(&self, mut b: BootHttpClientBuilder) -> BootHttpClientBuilder {
        if let Some(t) = duration(self.timeout_ms) {
            b = b.timeout(t);
        }
        if let Some(t) = duration(self.connect_timeout_ms) {
            b = b.connect_timeout(t);
        }
        if let Some(t) = duration(self.read_timeout_ms) {
            b = b.read_timeout(t);
        }
        if let Some(t) = duration(self.pool_idle_timeout_ms) {
            b = b.pool_idle_timeout(t);
        }
        if let Some(t) = duration(self.http2_keep_alive_timeout_ms) {
            b = b.http2_keep_alive_timeout(t);
        }
        if let Some(n) = self.pool_max_idle_per_host {
            b = b.pool_max_idle_per_host(n);
        }
        if let Some(t) = duration(self.tcp_keepalive_ms) {
            b = b.tcp_keepalive(t);
        }
        if let Some(t) = duration(self.tcp_keepalive_interval_ms) {
            b = b.tcp_keepalive_interval(t);
        }
        if let Some(n) = self.tcp_keepalive_retries {
            b = b.tcp_keepalive_retries(n);
        }
        if let Some(on) = self.tcp_nodelay {
            b = b.tcp_nodelay(on);
        }
        if let Some(t) = duration(self.http2_keep_alive_interval_ms) {
            b = b.http2_keep_alive_interval(t);
        }
        if let Some(on) = self.http2_keep_alive_while_idle {
            b = b.http2_keep_alive_while_idle(on);
        }
        if let Some(v) = self.http_version {
            b = b.http_version(v);
        }
        if let Some(n) = self.max_redirects {
            b = b.max_redirects(n);
        }
        if let Some(on) = self.referer {
            b = b.referer(on);
        }
        if let Some(ua) = &self.user_agent {
            b = b.user_agent(ua.clone());
        }
        if let Some(n) = self.max_retries {
            b = b.max_retries(n);
        }
        if let Some(ms) = duration(self.retry_base_delay_ms) {
            b = b.retry_base_delay(ms);
        }
        b
    }
}
