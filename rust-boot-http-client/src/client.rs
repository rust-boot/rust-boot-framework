//! `BootHttpClient` — the single propagation + execution path (LLD-07 §1).

use std::time::Duration;

use reqwest::{RequestBuilder, Response};
use rust_boot_core::context::{
    current_context, ContextCarrier, ContextPropagator, DefaultPropagator, PropagationPolicy,
    RequestContext,
};

use crate::carrier::HeaderMapCarrier;
use crate::error::ClientError;

/// TLS-material errors from the client builder (startup-time, never
/// request-time). Messages name the problem, never the key bytes.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// The client certificate/key PEM could not be parsed.
    #[error("invalid client identity PEM: {0}")]
    Identity(String),
    /// A CA certificate PEM could not be parsed.
    #[error("invalid CA certificate PEM: {0}")]
    Certificate(String),
}

/// A policy-aware outbound HTTP client (a `reqwest::Client` wrapper).
///
/// Cheap to clone (the inner client is pooled/Arc'd). Construct with
/// [`BootHttpClient::builder`]; register the instance as a concrete DI leaf:
/// `ContextBuilder::register(Arc::new(client))` (the 6a primitive — this is
/// a runtime object, not a `#[component]` type).
///
/// Propagation contract (HLD-04 §6, ADR-0012 defaults):
/// - correlation id + `traceparent` inject **by default** (from the
///   `RequestContext`, explicit or ambient),
/// - whitelisted attributes only (`policy.headers`; empty ⇒ nothing else),
/// - `Authorization` only when enabled **and** the target host is
///   allow-listed (exact host match; increment 7 plan S3),
/// - cookies **never** (no cookie store is even compiled into reqwest here —
///   `rustls-tls`/`json` only, the `cookies` feature is off: hard rule made
///   structural),
/// - no ambient context ⇒ plain execution, headers untouched.
#[derive(Clone)]
pub struct BootHttpClient {
    inner: reqwest::Client,
    propagator: DefaultPropagator,
    token_exchange: Option<std::sync::Arc<dyn crate::token::TokenExchanger>>,
    retry: Retry,
}

/// Retry posture (increment 7 plan S5): **off by default**, and even when
/// enabled only transport-failure retries on idempotent, re-cloneable
/// requests. Deliberately *not* retried: HTTP-status failures (4xx/5xx are
/// `Ok` responses here — status policy is the app's edge) and body/decode
/// errors (the response already arrived).
#[derive(Clone)]
struct Retry {
    max: u32,
    base_delay: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            max: 0,
            base_delay: Duration::from_millis(100),
        }
    }
}

/// Methods whose re-execution cannot duplicate a side effect at the HTTP
/// layer (PUT is idempotent by spec; `try_clone` additionally guards against
/// streaming bodies that cannot be re-sent at all).
fn is_idempotent(method: &reqwest::Method) -> bool {
    // `Method` is a struct of constants, not an enum — array compare.
    [
        reqwest::Method::GET,
        reqwest::Method::HEAD,
        reqwest::Method::OPTIONS,
        reqwest::Method::PUT,
        reqwest::Method::DELETE,
        reqwest::Method::TRACE,
    ]
    .contains(method)
}

/// Transport classification for retry: connect + timeout only (S5).
fn is_retryable_error(e: &reqwest::Error) -> bool {
    e.is_connect() || e.is_timeout()
}

impl BootHttpClient {
    /// A client with the ADR-0012 default policy.
    pub fn new() -> Self {
        Self::builder().build()
    }

    pub fn builder() -> BootHttpClientBuilder {
        BootHttpClientBuilder::default()
    }

    // Verb shorthands return a client-bound [`Outbound`] whose `.send()` is
    // the propagation pipeline. (A raw `reqwest::RequestBuilder` would let
    // `client.get(url).send()` silently bypass propagation — reqwest's own
    // send. The HLD-04 §6 fluency requires the builder to know its client.)
    pub fn get<U: reqwest::IntoUrl>(&self, url: U) -> Outbound<'_> {
        Outbound::new(self, self.inner.get(url))
    }
    pub fn post<U: reqwest::IntoUrl>(&self, url: U) -> Outbound<'_> {
        Outbound::new(self, self.inner.post(url))
    }
    pub fn put<U: reqwest::IntoUrl>(&self, url: U) -> Outbound<'_> {
        Outbound::new(self, self.inner.put(url))
    }
    pub fn patch<U: reqwest::IntoUrl>(&self, url: U) -> Outbound<'_> {
        Outbound::new(self, self.inner.patch(url))
    }
    pub fn delete<U: reqwest::IntoUrl>(&self, url: U) -> Outbound<'_> {
        Outbound::new(self, self.inner.delete(url))
    }
    pub fn head<U: reqwest::IntoUrl>(&self, url: U) -> Outbound<'_> {
        Outbound::new(self, self.inner.head(url))
    }

    /// The Spring-DX path (LLD-07 §5): read the ambient `current_context()`
    /// and [`send_with`] it; with no ambient context the request executes
    /// unmodified.
    ///
    /// [`send_with`]: Self::send_with
    pub async fn send<R: Into<RequestBuilder>>(&self, req: R) -> Result<Response, ClientError> {
        match current_context() {
            Some(ctx) => self.send_with(&ctx, req).await,
            None => self.send_bare(req).await,
        }
    }

    /// The explicit path (ADR-0006 §3: explicit passing is the primary
    /// style; this is also the deterministic test seam).
    pub async fn send_with<R: Into<RequestBuilder>>(
        &self,
        ctx: &RequestContext,
        req: R,
    ) -> Result<Response, ClientError> {
        let mut request = req
            .into()
            .build()
            .map_err(|e| ClientError::Invalid(e.to_string()))?;
        {
            // Scope the carrier borrow so the host gate can borrow the url after.
            let host = request.url().host_str().unwrap_or_default().to_owned();
            let mut carrier = HeaderMapCarrier(request.headers_mut());
            self.propagator.inject(ctx, &mut carrier);
            self.inject_credentials(ctx, &mut carrier, &host).await?;
        }
        self.execute(request).await
    }

    /// Credential paths, LLD-07 §4 + increment 7 plan S7 — gated by
    /// `authorization.enabled` as the master switch (secure by default):
    ///
    /// | exchanger | host allow-listed | outcome |
    /// |---|---|---|
    /// | yes | (not required — audience-scoped) | exchanged scoped bearer |
    /// | no | yes | raw bearer forward |
    /// | no | no | nothing |
    ///
    /// Exchange failure is **fail-closed**: the request does not proceed
    /// with partial credentials (a mysterious downstream 401 is worse than
    /// an explicit `ClientError::TokenExchange`).
    async fn inject_credentials(
        &self,
        ctx: &RequestContext,
        carrier: &mut HeaderMapCarrier<'_>,
        host: &str,
    ) -> Result<(), ClientError> {
        let auth_policy = &self.propagator.policy.authorization;
        if !auth_policy.enabled {
            return Ok(());
        }
        let Some(incoming) = ctx.security().authorization() else {
            return Ok(());
        };
        match &self.token_exchange {
            Some(exchanger) => match exchanger.exchange(incoming, host).await {
                Ok(token) => {
                    use rust_boot_core::ExposeSecret;
                    carrier.set(
                        rust_boot_core::context::AUTHORIZATION_HEADER,
                        token.expose_secret().to_string(),
                    );
                    Ok(())
                }
                Err(e) => Err(ClientError::TokenExchange {
                    message: e.to_string(),
                }),
            },
            None => {
                if auth_policy.allows_host(host) {
                    self.propagator.inject_authorization(ctx, carrier);
                }
                Ok(())
            }
        }
    }

    /// Execute with no propagation (ambient path found nothing).
    pub async fn send_bare<R: Into<RequestBuilder>>(
        &self,
        req: R,
    ) -> Result<Response, ClientError> {
        let request = req
            .into()
            .build()
            .map_err(|e| ClientError::Invalid(e.to_string()))?;
        self.execute(request).await
    }

    async fn execute(&self, request: reqwest::Request) -> Result<Response, ClientError> {
        // Retry loop (plan S5): attempt 0 always runs; a re-send needs
        // budget + idempotent method + a cloneable request (streaming
        // bodies return None) + a transport-class error.
        let mut attempt = 0u32;
        let mut current = request;
        loop {
            let spare = (attempt < self.retry.max && is_idempotent(current.method()))
                .then(|| current.try_clone())
                .flatten();
            match self.inner.execute(current).await {
                Ok(resp) => return Ok(resp),
                Err(e) => {
                    if attempt < self.retry.max && is_retryable_error(&e) {
                        if let Some(next) = spare {
                            attempt += 1;
                            let delay = self
                                .retry
                                .base_delay
                                .saturating_mul(1 << attempt.min(4))
                                .min(Duration::from_secs(2));
                            tokio::time::sleep(delay).await;
                            current = next;
                            continue;
                        }
                    }
                    return Err(e.into());
                }
            }
        }
    }

    /// The active propagation policy (read-only introspection).
    pub fn policy(&self) -> &PropagationPolicy {
        &self.propagator.policy
    }
}

impl Default for BootHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Protocol selection for the client.
///
/// reqwest's `http1_only()` and `http2_prior_knowledge()` are mutually
/// exclusive, so configuration exposes one enum instead of two booleans
/// (ADR-0026).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HttpVersion {
    /// Negotiate per request (reqwest default).
    #[default]
    Auto,
    /// HTTP/1 only (`ClientBuilder::http1_only`).
    Http1,
    /// HTTP/2 only, prior knowledge (`ClientBuilder::http2_prior_knowledge`).
    Http2,
}

/// Builder for [`BootHttpClient`].
#[derive(Default)]
pub struct BootHttpClientBuilder {
    propagator: Option<DefaultPropagator>,
    token_exchange: Option<std::sync::Arc<dyn crate::token::TokenExchanger>>,
    timeout: Option<Duration>,
    connect_timeout: Option<Duration>,
    read_timeout: Option<Duration>,
    pool_idle_timeout: Option<Duration>,
    pool_max_idle_per_host: Option<usize>,
    tcp_keepalive: Option<Duration>,
    tcp_keepalive_interval: Option<Duration>,
    tcp_keepalive_retries: Option<u32>,
    tcp_nodelay: Option<bool>,
    http2_keep_alive_interval: Option<Duration>,
    http2_keep_alive_timeout: Option<Duration>,
    http2_keep_alive_while_idle: Option<bool>,
    http_version: Option<HttpVersion>,
    max_redirects: Option<u32>,
    referer: Option<bool>,
    retry_policy: Option<reqwest::retry::Builder>,
    identity: Option<reqwest::Identity>,
    root_certificates: Vec<reqwest::Certificate>,
    use_rustls: bool,
    user_agent: Option<String>,
    max_retries: Option<u32>,
    retry_base_delay: Option<Duration>,
}

impl BootHttpClientBuilder {
    /// Full control over the inject/extract policy.
    pub fn propagator(mut self, propagator: DefaultPropagator) -> Self {
        self.propagator = Some(propagator);
        self
    }

    /// Preferred credential path (LLD-07 §4): exchange the incoming bearer
    /// for an audience-scoped token before sending. Implies
    /// `authorization.enabled = true` is required in the policy as well —
    /// the master switch stays the switch.
    pub fn token_exchange(
        mut self,
        exchanger: std::sync::Arc<dyn crate::token::TokenExchanger>,
    ) -> Self {
        self.token_exchange = Some(exchanger);
        self
    }

    /// Sugar: build a `DefaultPropagator` from just a policy.
    pub fn policy(mut self, policy: PropagationPolicy) -> Self {
        self.propagator = Some(DefaultPropagator::with_policy(policy));
        self
    }

    /// End-to-end request timeout (HLD-04 §6 timeouts; retries opt-in later).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// Per-read timeout: applies to each read operation and resets after a
    /// successful read (stalled-body detection; ADR-0026).
    pub fn read_timeout(mut self, timeout: Duration) -> Self {
        self.read_timeout = Some(timeout);
        self
    }

    /// How long an idle keep-alive socket may stay in the pool.
    pub fn pool_idle_timeout(mut self, timeout: Duration) -> Self {
        self.pool_idle_timeout = Some(timeout);
        self
    }

    /// Maximum idle connections kept per host.
    pub fn pool_max_idle_per_host(mut self, max: usize) -> Self {
        self.pool_max_idle_per_host = Some(max);
        self
    }

    /// `SO_KEEPALIVE` duration for all sockets.
    pub fn tcp_keepalive(mut self, duration: Duration) -> Self {
        self.tcp_keepalive = Some(duration);
        self
    }

    /// `SO_KEEPALIVE` probe interval.
    pub fn tcp_keepalive_interval(mut self, interval: Duration) -> Self {
        self.tcp_keepalive_interval = Some(interval);
        self
    }

    /// `SO_KEEPALIVE` probe retry count.
    pub fn tcp_keepalive_retries(mut self, retries: u32) -> Self {
        self.tcp_keepalive_retries = Some(retries);
        self
    }

    /// `TCP_NODELAY` on sockets (reqwest default: on).
    pub fn tcp_nodelay(mut self, enabled: bool) -> Self {
        self.tcp_nodelay = Some(enabled);
        self
    }

    /// HTTP/2 keep-alive ping interval.
    pub fn http2_keep_alive_interval(mut self, interval: Duration) -> Self {
        self.http2_keep_alive_interval = Some(interval);
        self
    }

    /// How long to wait for a keep-alive ping acknowledgement.
    pub fn http2_keep_alive_timeout(mut self, timeout: Duration) -> Self {
        self.http2_keep_alive_timeout = Some(timeout);
        self
    }

    /// Whether HTTP/2 keep-alive applies while the connection is idle.
    pub fn http2_keep_alive_while_idle(mut self, enabled: bool) -> Self {
        self.http2_keep_alive_while_idle = Some(enabled);
        self
    }

    /// Protocol selection (HTTP/1 only, HTTP/2 prior knowledge, or auto).
    pub fn http_version(mut self, version: HttpVersion) -> Self {
        self.http_version = Some(version);
        self
    }

    /// Redirect cap; `0` disables redirects entirely (reqwest default: 10).
    pub fn max_redirects(mut self, max: u32) -> Self {
        self.max_redirects = Some(max);
        self
    }

    /// Whether reqwest sets the `Referer` header automatically (default on).
    pub fn referer(mut self, enabled: bool) -> Self {
        self.referer = Some(enabled);
        self
    }

    /// reqwest's own protocol-retry policy (programmatic escape hatch; the
    /// framework retry loop stays the config surface, ADR-0026 §5).
    pub fn retry(mut self, policy: reqwest::retry::Builder) -> Self {
        self.retry_policy = Some(policy);
        self
    }

    /// Client identity for mTLS from a PEM bundle (certificate + private
    /// key). Implies the rustls backend. Programmatic only: config can point
    /// at files, but the PEM itself is never a config value (ADR-0027).
    pub fn identity_pem(mut self, pem: &[u8]) -> Result<Self, TlsError> {
        let identity =
            reqwest::Identity::from_pem(pem).map_err(|e| TlsError::Identity(e.to_string()))?;
        self.identity = Some(identity);
        self.use_rustls = true;
        Ok(self)
    }

    /// Extra trust anchor (CA certificate PEM). Merges with the built-in roots.
    pub fn add_root_certificate_pem(mut self, pem: &[u8]) -> Result<Self, TlsError> {
        let cert = reqwest::Certificate::from_pem(pem)
            .map_err(|e| TlsError::Certificate(e.to_string()))?;
        self.root_certificates.push(cert);
        Ok(self)
    }

    /// Force the rustls TLS backend (needed when an identity is set).
    pub fn use_rustls_tls(mut self) -> Self {
        self.use_rustls = true;
        self
    }

    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = Some(ua.into());
        self
    }

    /// Transport-failure retries for idempotent requests (default 0 —
    /// off). See [`Retry` doc]. Timeout errors count as transport here;
    /// HTTP statuses are never errors and never retried.
    ///
    /// [`Retry` doc]: crate::BootHttpClient
    pub fn max_retries(mut self, n: u32) -> Self {
        self.max_retries = Some(n);
        self
    }

    /// First retry sleeps this long, then doubles per attempt, capped 2s.
    pub fn retry_base_delay(mut self, delay: Duration) -> Self {
        self.retry_base_delay = Some(delay);
        self
    }

    pub fn build(self) -> BootHttpClient {
        let mut client = reqwest::Client::builder();
        if let Some(t) = self.timeout {
            client = client.timeout(t);
        }
        if let Some(t) = self.connect_timeout {
            client = client.connect_timeout(t);
        }
        if let Some(t) = self.read_timeout {
            client = client.read_timeout(t);
        }
        if let Some(t) = self.pool_idle_timeout {
            client = client.pool_idle_timeout(t);
        }
        if let Some(n) = self.pool_max_idle_per_host {
            client = client.pool_max_idle_per_host(n);
        }
        if let Some(t) = self.tcp_keepalive {
            client = client.tcp_keepalive(t);
        }
        if let Some(t) = self.tcp_keepalive_interval {
            client = client.tcp_keepalive_interval(t);
        }
        if let Some(n) = self.tcp_keepalive_retries {
            client = client.tcp_keepalive_retries(n);
        }
        if let Some(on) = self.tcp_nodelay {
            client = client.tcp_nodelay(on);
        }
        if let Some(t) = self.http2_keep_alive_interval {
            client = client.http2_keep_alive_interval(t);
        }
        if let Some(t) = self.http2_keep_alive_timeout {
            client = client.http2_keep_alive_timeout(t);
        }
        if let Some(on) = self.http2_keep_alive_while_idle {
            client = client.http2_keep_alive_while_idle(on);
        }
        match self.http_version.unwrap_or_default() {
            HttpVersion::Http1 => client = client.http1_only(),
            HttpVersion::Http2 => client = client.http2_prior_knowledge(),
            HttpVersion::Auto => {}
        }
        if let Some(n) = self.max_redirects {
            client = client.redirect(if n == 0 {
                reqwest::redirect::Policy::none()
            } else {
                reqwest::redirect::Policy::limited(n as usize)
            });
        }
        if let Some(on) = self.referer {
            client = client.referer(on);
        }
        if let Some(policy) = self.retry_policy {
            client = client.retry(policy);
        }
        if self.use_rustls {
            client = client.use_rustls_tls();
        }
        if let Some(identity) = self.identity {
            client = client.identity(identity);
        }
        for certificate in self.root_certificates {
            client = client.add_root_certificate(certificate);
        }
        if let Some(ua) = self.user_agent {
            client = client.user_agent(ua);
        }
        BootHttpClient {
            inner: client
                .build()
                .expect("reqwest client builds with these options"),
            propagator: self.propagator.unwrap_or_default(),
            token_exchange: self.token_exchange,
            retry: Retry {
                max: self.max_retries.unwrap_or(0),
                base_delay: self.retry_base_delay.unwrap_or(Duration::from_millis(100)),
            },
        }
    }
}

/// A client-bound outbound request: `.send()` runs the propagation
/// pipeline (LLD-07 §1 — HLD-04 §6's "no manual header plumbing" fluency).
///
/// Chain methods forward to reqwest and stay wrapped. [`into_builder`](Self::into_builder)
/// exposes the raw builder for the full reqwest surface — passing it back
/// through [`BootHttpClient::send`]/[`send_with`](BootHttpClient::send_with)
/// keeps propagation; calling the builder's **own** `send()` skips it
/// (deliberate escape hatch, documented foot-gun).
pub struct Outbound<'a> {
    client: &'a BootHttpClient,
    builder: RequestBuilder,
}

impl<'a> Outbound<'a> {
    fn new(client: &'a BootHttpClient, builder: RequestBuilder) -> Self {
        Self { client, builder }
    }

    /// Propagate the ambient context (or execute plain if there is none).
    pub async fn send(self) -> Result<Response, ClientError> {
        self.client.send(self.builder).await
    }

    /// Propagate an explicit context (ADR-0006 §3 primary path).
    pub async fn send_with(self, ctx: &RequestContext) -> Result<Response, ClientError> {
        self.client.send_with(ctx, self.builder).await
    }

    pub fn json<T: serde::Serialize + ?Sized>(self, value: &T) -> Self {
        Self::new(self.client, self.builder.json(value))
    }

    pub fn form<T: serde::Serialize + ?Sized>(self, form: &T) -> Self {
        Self::new(self.client, self.builder.form(form))
    }

    /// Forwards to reqwest: a serialization failure is *deferred* to
    /// build/send time (reqwest's contract), surfacing there as
    /// `ClientError::Invalid`.
    pub fn query<T: serde::Serialize + ?Sized>(self, params: &T) -> Self {
        Self::new(self.client, self.builder.query(params))
    }

    pub fn header<K, V>(self, key: K, value: V) -> Self
    where
        reqwest::header::HeaderName: TryFrom<K>,
        <reqwest::header::HeaderName as TryFrom<K>>::Error: Into<http::Error>,
        reqwest::header::HeaderValue: TryFrom<V>,
        <reqwest::header::HeaderValue as TryFrom<V>>::Error: Into<http::Error>,
    {
        Self::new(self.client, self.builder.header(key, value))
    }

    pub fn headers(self, headers: reqwest::header::HeaderMap) -> Self {
        Self::new(self.client, self.builder.headers(headers))
    }

    pub fn body<B: Into<reqwest::Body>>(self, body: B) -> Self {
        Self::new(self.client, self.builder.body(body))
    }

    pub fn basic_auth<U, P>(self, username: U, password: Option<P>) -> Self
    where
        U: std::fmt::Display,
        P: std::fmt::Display,
    {
        Self::new(self.client, self.builder.basic_auth(username, password))
    }

    /// Escape hatch: the underlying reqwest builder (see the type docs).
    pub fn into_builder(self) -> RequestBuilder {
        self.builder
    }

    /// Per-call deadline, overriding the client default for this request
    /// (reqwest `RequestBuilder::timeout`; ADR-0026 §7). Useful when one call
    /// must fit inside a shorter inbound deadline (ADR-0025).
    pub fn timeout(self, timeout: Duration) -> Self {
        Self::new(self.client, self.builder.timeout(timeout))
    }
}

impl From<Outbound<'_>> for RequestBuilder {
    fn from(o: Outbound<'_>) -> RequestBuilder {
        o.builder
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idempotent_gate() {
        assert!(is_idempotent(&reqwest::Method::GET));
        assert!(is_idempotent(&reqwest::Method::PUT));
        assert!(!is_idempotent(&reqwest::Method::POST));
        assert!(!is_idempotent(&reqwest::Method::PATCH));
    }

    #[test]
    fn error_gate_matches_observed_classes() {
        // A refused connection is an `is_connect` error ⇒ retryable; we
        // obtain a real one (cannot fabricate reqwest::Error otherwise).
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let client = reqwest::Client::new();
            let err = client.get("http://127.0.0.1:1/").send().await.unwrap_err();
            assert!(is_retryable_error(&err), "connect error must retry");
        });
    }

    #[test]
    fn resendable_request_clones() {
        // try_clone is the hard "no duplicate wire effect" guard: a plain
        // GET (empty body) clones and can therefore be retried. Streaming
        // bodies yield None — that path needs reqwest's `stream` feature to
        // construct, so it's covered by the gate's `.then(...).flatten()`
        // logic rather than a fabricated Body here.
        let req = reqwest::Request::new(
            reqwest::Method::GET,
            "http://example.invalid/".parse().unwrap(),
        );
        assert!(req.try_clone().is_some(), "plain GET clones");
    }
}
