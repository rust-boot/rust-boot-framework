//! The auto-configured BootHttpClient: policy/timeout values flow from
//! config, and an app-registered client backs the module off.

#![cfg(feature = "http-client")]

// Force-load the autoconfigure CGU so its slice entry is linked (see
// http_client_anchor docs).
#[used]
static ANCHOR: fn() = rust_boot_autoconfigure::http_client_anchor;

use rust_boot_core::{AppContext, Config};
use rust_boot_http_client::BootHttpClient;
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
