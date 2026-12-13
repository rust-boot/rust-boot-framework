//! `BootHttpClient` — the single propagation + execution path (LLD-07 §1).

use std::time::Duration;

use reqwest::{RequestBuilder, Response};
use rust_boot_core::context::{
    current_context, ContextCarrier, ContextPropagator, DefaultPropagator, PropagationPolicy,
    RequestContext,
};

use crate::carrier::HeaderMapCarrier;
use crate::error::ClientError;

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

/// Builder for [`BootHttpClient`].
#[derive(Default)]
pub struct BootHttpClientBuilder {
    propagator: Option<DefaultPropagator>,
    token_exchange: Option<std::sync::Arc<dyn crate::token::TokenExchanger>>,
    timeout: Option<Duration>,
    connect_timeout: Option<Duration>,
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
