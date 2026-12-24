//! The auto-configured BootHttpClient: policy/timeout values flow from
//! config, and an app-registered client backs the module off.

#![cfg(feature = "http-client")]

// Force-load the autoconfigure CGU so its slice entry is linked (see
// http_client_anchor docs).
#[used]
static ANCHOR: fn() = rust_boot_autoconfigure::http_client_anchor;

use rust_boot_autoconfigure::http_client::{build_named_clients, NamedClientTlsPaths};
use rust_boot_core::{AppContext, Config, ContextError};
use rust_boot_http_client::{BootHttpClient, ClientError, HttpClient, HttpClients};
use std::collections::BTreeMap;
use std::sync::Arc;

fn cfg() -> Config {
    Config::builder()
        .no_process_env()
        .no_process_args()
        .toml_str(
            r#"
            [context.propagation]
            headers = ["x-tenant-id"]
            [context.propagation.authorization]
            enabled = true
            allowed-hosts = ["payments.internal"]
            [http-client]
            timeout-ms = 2500
            max-retries = 3
            user-agent = "rust-boot-demo/9"
            "#,
        )
        .build()
        .unwrap()
}

#[test]
fn module_registers_client_from_config() {
    let ctx = AppContext::builder().config(cfg()).build().unwrap();
    let client = ctx
        .get::<BootHttpClient>()
        .expect("autoconfigure module registered the client");
    let p = client.policy();
    // context: values flowed through
    assert!(p.authorization.enabled);
    assert_eq!(p.authorization.allowed_hosts, vec!["payments.internal"]);
    assert_eq!(p.headers, vec!["x-tenant-id"]);
}

#[test]
fn app_supplied_client_backs_the_module_off() {
    // The app registers its OWN client (default policy: auth off) BEFORE
    // build — the module must not overwrite it.
    let custom = BootHttpClient::new();
    let ctx = AppContext::builder()
        .config(cfg())
        .register(Arc::new(custom))
        .build()
        .unwrap();
    let client = ctx.get::<BootHttpClient>().unwrap();
    assert!(
        !client.policy().authorization.enabled,
        "app client survived (back-off): the module's config policy is absent"
    );
}

#[tokio::test]
async fn module_client_works_for_a_real_round_trip() {
    // Prove the defaulted client is fully functional, not a hollow config:
    // spin a stub, send with an ambient context, see the correlation AND
    // the send-time-applied default headers arrive. (reqwest attaches
    // client defaults — user-agent — at send, so this must be an e2e, not
    // a built-request assertion.)
    use axum::extract::Request;
    use axum::routing::any;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = axum::Router::new().fallback(any(|req: Request| async move {
            let h = |n: &str| {
                req.headers()
                    .get(n)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("<absent>")
                    .to_owned()
            };
            format!("{}|{}", h("x-correlation-id"), h("user-agent"))
        }));
        axum::serve(listener, app).await.unwrap();
    });

    let ctx = Arc::new(AppContext::builder().config(cfg()).build().unwrap());
    let client = ctx.get::<BootHttpClient>().unwrap();
    let rc = rust_boot_core::RequestContext::builder()
        .correlation_id("auto-9")
        .build();
    let echoed = rust_boot_core::with_context(Arc::new(rc), async move {
        client
            .get(format!("http://{addr}/x"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    })
    .await;
    let (cid, ua) = echoed.split_once('|').unwrap();
    assert_eq!(
        cid, "auto-9",
        "ambient propagation through the module client"
    );
    assert_eq!(
        ua, "rust-boot-demo/9",
        "http-client.user-agent applied at send"
    );
}

// ---------------------------------------------------------------------------
// Named clients (ADR-0026)
// ---------------------------------------------------------------------------

/// `http-client.timeout-ms` = 40 ms default; `payments` overrides to 5 s;
/// `inventory` inherits the default (its only own key is a connect timeout).
fn cfg_with_clients() -> Config {
    Config::builder()
        .no_process_env()
        .no_process_args()
        .toml_str(
            r#"
            [http-client]
            timeout-ms = 40
            [http-client.clients.payments]
            base-url = "http://payments.internal"
            [http-client.clients.payments.settings]
            timeout-ms = 5000
            [http-client.clients.inventory.settings]
            connect-timeout-ms = 10
            "#,
        )
        .build()
        .unwrap()
}

/// Serves 200 after `delay_ms`.
async fn slow_stub(delay_ms: u64) -> String {
    use axum::routing::any;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = axum::Router::new().fallback(any(move || async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            "ok"
        }));
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[test]
fn no_clients_section_registers_no_registry() {
    let ctx = AppContext::builder().config(cfg()).build().unwrap();
    assert!(
        ctx.get::<HttpClients>().is_none(),
        "empty clients ⇒ no registry component"
    );
}

#[tokio::test]
async fn named_clients_register_and_inherit_per_field() {
    let base = slow_stub(300).await;
    let ctx = AppContext::builder()
        .config(cfg_with_clients())
        .build()
        .unwrap();
    let clients = ctx.get::<HttpClients>().expect("named registry registered");
    assert_eq!(
        clients.names().collect::<Vec<_>>(),
        vec!["inventory", "payments"]
    );

    // payments overrides the 40 ms default ⇒ the 300 ms stub succeeds.
    let payments = clients.get("payments").unwrap();
    assert_eq!(payments.base_url(), Some("http://payments.internal"));
    assert!(payments.get(&base).send().await.is_ok());

    // inventory inherits the 40 ms default ⇒ it times out.
    let inventory = clients.get("inventory").unwrap();
    let err = inventory.get(&base).send().await.unwrap_err();
    assert!(matches!(err, ClientError::Timeout), "{err:?}");
}

#[test]
fn unknown_named_client_key_fails_startup() {
    let cfg = Config::builder()
        .no_process_env()
        .no_process_args()
        .toml_str("[http-client.clients.payments]\ntimeout = 5")
        .build()
        .unwrap();
    let err = AppContext::builder().config(cfg).build().unwrap_err();
    assert!(matches!(err, ContextError::Config { .. }), "{err:?}");
}

#[test]
fn tls_material_paths_are_validated_at_startup() {
    // A configured cert/key that cannot be read is a startup error, not a
    // request-time surprise (ADR-0027).
    let cfg = Config::builder()
        .no_process_env()
        .no_process_args()
        .toml_str(
            r#"
            [http-client.clients.payments]
            client-cert = "certs/does-not-exist.crt"
            client-key = "certs/does-not-exist.key"
            "#,
        )
        .build()
        .unwrap();
    let err = AppContext::builder().config(cfg).build().unwrap_err();
    assert!(matches!(err, ContextError::Config { .. }), "{err:?}");
    assert!(err.to_string().contains("client certificate"), "{err}");
}

#[test]
fn tls_path_overrides_apply_before_file_validation() {
    let cfg = Config::builder()
        .no_process_env()
        .no_process_args()
        .toml_str(
            r#"
            [http-client.clients.payments]
            base-url = "https://payments.internal"
            "#,
        )
        .build()
        .unwrap();
    let mut overrides = BTreeMap::new();
    overrides.insert(
        "payments".to_string(),
        NamedClientTlsPaths {
            client_cert: Some("certs/override-does-not-exist.crt".into()),
            client_key: Some("certs/override-does-not-exist.key".into()),
            ca_cert: None,
        },
    );
    let err = build_named_clients(&cfg, &overrides).unwrap_err();
    assert!(matches!(err, ContextError::Config { .. }), "{err:?}");
    assert!(
        err.to_string().contains("override-does-not-exist.crt"),
        "{err}"
    );
}

#[cfg(feature = "secrets")]
#[tokio::test]
async fn secret_ref_tls_paths_resolve_through_secret_manager() {
    use rust_boot_autoconfigure::http_client::resolve_tls_secret_refs;
    use rust_boot_secrets::{InMemorySecretManager, SecretRef as SecretLocator, SecretString};

    let cfg = Config::builder()
        .no_process_env()
        .no_process_args()
        .toml_str(
            r#"
            [http-client.clients.payments]
            base-url = "https://payments.internal"
            client-cert = { secret-ref = "client-cert" }
            client-key = { secret-ref = "client-key" }
            ca-cert = { secret-ref = "ca-cert" }
            "#,
        )
        .build()
        .unwrap();

    let secret = |value: &str| SecretString::new(value.to_string().into_boxed_str());
    let secrets = InMemorySecretManager::with_secrets([
        (
            SecretLocator::new("client-cert"),
            secret("certs/client.crt"),
        ),
        (SecretLocator::new("client-key"), secret("certs/client.key")),
        (SecretLocator::new("ca-cert"), secret("certs/ca.crt")),
    ]);

    // The synchronous builder refuses an unresolved secret-ref instead of
    // silently dropping TLS material.
    let err = build_named_clients(&cfg, &BTreeMap::new()).unwrap_err();
    assert!(
        err.to_string().contains("refers to secret `client-cert`"),
        "{err}"
    );

    let overrides = resolve_tls_secret_refs(&cfg, &secrets).await.unwrap();
    let paths = &overrides["payments"];
    assert_eq!(paths.client_cert.as_deref(), Some("certs/client.crt"));
    assert_eq!(paths.client_key.as_deref(), Some("certs/client.key"));
    assert_eq!(paths.ca_cert.as_deref(), Some("certs/ca.crt"));
    assert_eq!(overrides.len(), 1);
}

#[test]
fn client_cert_without_key_is_a_startup_error() {
    let cfg = Config::builder()
        .no_process_env()
        .no_process_args()
        .toml_str(
            r#"
            [http-client.clients.payments]
            client-cert = "certs/client.crt"
            "#,
        )
        .build()
        .unwrap();
    let err = AppContext::builder().config(cfg).build().unwrap_err();
    assert!(matches!(err, ContextError::Config { .. }), "{err:?}");
    assert!(err.to_string().contains("must be set together"), "{err}");
}

#[test]
fn nested_settings_override_legacy_flat_fields() {
    let cfg = Config::builder()
        .no_process_env()
        .no_process_args()
        .toml_str(
            r#"
            [http-client]
            timeout-ms = 111
            user-agent = "flat"
            [http-client.settings]
            timeout-ms = 222
            connect-timeout-ms = 5
            "#,
        )
        .build()
        .unwrap();
    let http: rust_boot_autoconfigure::HttpConfig = cfg.extract_prefix("http-client").unwrap();
    let s = http.default_settings();
    assert_eq!(s.timeout_ms, Some(222), "settings: wins over the flat key");
    assert_eq!(s.connect_timeout_ms, Some(5));
    assert_eq!(s.user_agent.as_deref(), Some("flat"), "flat still binds");
}

#[test]
fn app_registered_registry_backs_off_the_named_module() {
    let own = HttpClients::new([(
        "own".to_owned(),
        HttpClient::new(None, BootHttpClient::new()),
    )]);
    let ctx = AppContext::builder()
        .config(cfg_with_clients())
        .register(Arc::new(own))
        .build()
        .unwrap();
    let clients = ctx.get::<HttpClients>().unwrap();
    assert_eq!(clients.names().collect::<Vec<_>>(), vec!["own"]);
}

#[test]
fn app_client_backs_off_only_the_default_module() {
    let ctx = AppContext::builder()
        .config(cfg_with_clients())
        .register(Arc::new(BootHttpClient::new()))
        .build()
        .unwrap();
    let clients = ctx.get::<HttpClients>().expect("named module still runs");
    assert_eq!(clients.len(), 2);
}
