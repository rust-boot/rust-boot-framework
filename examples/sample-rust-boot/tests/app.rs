//! Regression tests for the sample: the same claims the Spring tests made,
//! but through the real rust-boot router in-process (no socket).
//!
//! Authentication uses an HMAC secret instead of Keycloak, so the tests need
//! no running IdP; the JWKS path is the one production config selects, and it
//! is the framework verifier in both cases (`KeycloakAuthenticator` only maps
//! the nested realm-roles claim).

use std::sync::Arc;

use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use rust_boot_security::jwt::JwtConfig;
use rust_boot_security::{with_principal, Principal, Role};
use rust_boot_test::TestServer;
use serde_json::{json, Value};

const SECRET: &[u8] = b"sample-rust-boot-test-secret";
const ISSUER: &str = "http://test-issuer/realms/acme";

fn token(roles: &[&str], username: &str) -> String {
    let exp = chrono::Utc::now().timestamp() + 300;
    let claims = json!({
        "sub": format!("user-{username}"),
        "preferred_username": username,
        "iss": ISSUER,
        "exp": exp,
        // The sample binds tokens to its Keycloak client and access-token type.
        "azp": "acme-web",
        "typ": "Bearer",
        "scope": "openid profile",
        "realm_access": { "roles": roles },
    });
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(SECRET).expect("test key"),
    )
    .expect("test token encodes")
}

fn authenticator() -> Arc<sample_rust_boot::auth::KeycloakAuthenticator> {
    let config = JwtConfig {
        issuer: Some(ISSUER.into()),
        algorithms: vec!["HS256".into()],
        secret: Some(rust_boot_core::SecretString::from(
            String::from_utf8(SECRET.to_vec()).unwrap(),
        )),
        roles_claim: String::new(),
        scope_claim: Some("scope".into()),
        required_claims: vec!["exp".into(), "sub".into()],
        ..JwtConfig::default()
    };
    Arc::new(
        sample_rust_boot::auth::KeycloakAuthenticator::from_jwt_config(config)
            .expect("HMAC authenticator builds"),
    )
}

async fn app() -> TestServer {
    // Isolated SQLite + migrations on; application.yml still supplies the
    // downstream URLs/cert paths (the clients are constructed but unused here).
    let ctx = sample_rust_boot::started_context_with(
        sample_rust_boot::config_overlaying(
            "[app.database]\nurl = \"sqlite::memory:\"\n[data]\nmigrate_on_start = true",
        ),
        Some(authenticator()),
    )
    .await;
    sample_rust_boot::seed(&ctx).await.expect("demo rows seed");
    let router = sample_rust_boot::app_router(Arc::clone(&ctx)).expect("router builds");
    TestServer::from_app(ctx, router)
}

// ---- authentication (401) and authorization (403) --------------------------

#[tokio::test]
async fn api_requires_a_bearer_token() {
    let server = app().await;
    let resp = server.get("/api/items").send().await;
    assert_eq!(resp.status_code(), 401);
    assert!(resp.is_problem());
}

#[tokio::test]
async fn token_without_acme_role_is_forbidden() {
    let server = app().await;
    let resp = server
        .get("/api/items")
        .bearer(&token(&["some-other-role"], "outsider"))
        .send()
        .await;
    assert_eq!(resp.status_code(), 403);
    assert!(resp.is_problem());
}

#[tokio::test]
async fn user_can_list_and_create_but_not_delete() {
    let server = app().await;
    let user = token(&["acme-user"], "demo");

    let listed = server.get("/api/items").bearer(&user).send().await;
    assert_eq!(listed.status_code(), 200);
    assert_eq!(listed.json_value().as_array().map(Vec::len), Some(3));

    let created = server
        .post("/api/items")
        .bearer(&user)
        .json(&json!({ "name": "Widget", "description": "from test", "quantity": 2 }))
        .send()
        .await;
    assert_eq!(created.status_code(), 201);
    let id = created.json_value()["id"].as_i64().expect("id assigned");

    let deleted = server
        .delete(&format!("/api/items/{id}"))
        .bearer(&user)
        .send()
        .await;
    assert_eq!(deleted.status_code(), 403, "delete needs acme-admin");

    let admin = token(&["acme-user", "acme-admin"], "admin");
    let deleted = server
        .delete(&format!("/api/items/{id}"))
        .bearer(&admin)
        .send()
        .await;
    assert_eq!(deleted.status_code(), 204);

    let missing = server
        .get(&format!("/api/items/{id}"))
        .bearer(&user)
        .send()
        .await;
    assert_eq!(missing.status_code(), 404);
}

// ---- caching (ADR-0028/0029) ------------------------------------------------

#[tokio::test]
async fn cached_reads_stay_consistent_across_put_and_evict() {
    let server = app().await;
    let user = token(&["acme-user"], "demo");

    // Warm the list cache ("all") and the by-id cache.
    let listed = server.get("/api/items").bearer(&user).send().await;
    assert_eq!(listed.status_code(), 200);
    let id = listed.json_value()[0]["id"].as_i64().expect("seeded id");
    let fetched = server
        .get(&format!("/api/items/{id}"))
        .bearer(&user)
        .send()
        .await;
    assert_eq!(fetched.status_code(), 200);

    // update runs `#[cache_put]` for the id and `#[cache_evict]` for "all".
    let updated = server
        .put(&format!("/api/items/{id}"))
        .bearer(&user)
        .json(&json!({
            "name": "Cached Widget",
            "description": "after cache",
            "quantity": 9
        }))
        .send()
        .await;
    assert_eq!(updated.status_code(), 200);

    // The by-id read must serve the value cache_put wrote, not the stale one.
    let again = server
        .get(&format!("/api/items/{id}"))
        .bearer(&user)
        .send()
        .await;
    assert_eq!(again.status_code(), 200);
    assert_eq!(again.json_value()["name"], "Cached Widget");

    // The list view was invalidated and reloads from the database.
    let listed = server.get("/api/items").bearer(&user).send().await;
    let row = listed
        .json_value()
        .as_array()
        .expect("array")
        .iter()
        .find(|row| row["id"] == id)
        .cloned()
        .expect("updated row present");
    assert_eq!(row["name"], "Cached Widget");

    // Deleting clears the whole namespace: the next read is a DB-backed 404,
    // not a stale cached model.
    let admin = token(&["acme-user", "acme-admin"], "admin");
    let deleted = server
        .delete(&format!("/api/items/{id}"))
        .bearer(&admin)
        .send()
        .await;
    assert_eq!(deleted.status_code(), 204);
    let gone = server
        .get(&format!("/api/items/{id}"))
        .bearer(&user)
        .send()
        .await;
    assert_eq!(gone.status_code(), 404);
}

// ---- validation and error shapes -------------------------------------------

#[tokio::test]
async fn invalid_payload_is_a_typed_400() {
    let server = app().await;
    let user = token(&["acme-user"], "demo");

    let blank = server
        .post("/api/items")
        .bearer(&user)
        .json(&json!({ "name": "   ", "quantity": 1 }))
        .send()
        .await;
    assert_eq!(blank.status_code(), 400);
    assert!(blank.is_problem());

    let negative = server
        .post("/api/items")
        .bearer(&user)
        .json(&json!({ "name": "ok", "quantity": -1 }))
        .send()
        .await;
    assert_eq!(negative.status_code(), 400);
    assert_eq!(negative.json_value()["errors"][0]["field"], "quantity");
}

#[tokio::test]
async fn unknown_item_is_a_404_problem() {
    let server = app().await;
    let resp = server
        .get("/api/items/9999")
        .bearer(&token(&["acme-user"], "demo"))
        .send()
        .await;
    assert_eq!(resp.status_code(), 404);
    assert!(resp.is_problem());
}

// ---- identity --------------------------------------------------------------

#[tokio::test]
async fn me_returns_principal_and_keycloak_claims() {
    let server = app().await;
    let resp = server
        .get("/api/me")
        .bearer(&token(&["acme-user", "acme-admin"], "admin"))
        .send()
        .await;
    assert_eq!(resp.status_code(), 200);
    let body: Value = resp.json_value();
    assert_eq!(body["subject"], "user-admin");
    assert_eq!(body["username"], "admin");
    assert_eq!(body["issuer"], ISSUER);
    assert_eq!(body["roles"], json!(["acme-admin", "acme-user"]));
    assert_eq!(body["scopes"], json!(["openid", "profile"]));
    assert!(body["expiresAt"].is_string());
    assert!(body["serverTime"].is_string());
}

// ---- service-layer check is independent of the web layer -------------------

#[tokio::test]
async fn service_rejects_a_non_admin_delete_without_any_controller() {
    let ctx = sample_rust_boot::started_context_with(
        sample_rust_boot::config_overlaying(
            "[app.database]\nurl = \"sqlite::memory:\"\n[data]\nmigrate_on_start = true",
        ),
        Some(authenticator()),
    )
    .await;
    sample_rust_boot::seed(&ctx).await.unwrap();

    let service = ctx
        .get::<sample_rust_boot::service::ItemService>()
        .expect("ItemService is registered");
    let user = Principal::new(
        "u1",
        [Role::parse("acme-user").unwrap()],
        std::iter::empty(),
    );
    let err = with_principal(user, async { service.delete(1).await })
        .await
        .expect_err("service denies non-admin delete");
    assert_eq!(err.status(), axum::http::StatusCode::FORBIDDEN);

    let admin = Principal::new(
        "u2",
        [Role::parse("acme-admin").unwrap()],
        std::iter::empty(),
    );
    with_principal(admin, async { service.delete(1).await })
        .await
        .expect("admin may delete");
}

// ---- actuator is public ----------------------------------------------------

#[tokio::test]
async fn actuator_health_is_public_and_reports_the_db() {
    let server = app().await;
    let resp = server.get("/actuator/health").send().await;
    assert_eq!(resp.status_code(), 200);
    let body = resp.json_value();
    assert_eq!(body["status"], "UP");
    assert_eq!(body["components"]["db"]["status"], "UP");
}

#[tokio::test]
async fn actuator_non_probe_endpoints_require_a_token() {
    let server = app().await;
    assert_eq!(server.get("/actuator/env").send().await.status_code(), 401);
    let resp = server
        .get("/actuator/env")
        .bearer(&token(&["acme-user"], "demo"))
        .send()
        .await;
    assert_eq!(resp.status_code(), 200);
}

// ---- declarative CORS (security.cors.*) -----------------------------------

#[tokio::test]
async fn cors_preflight_uses_the_configured_policy() {
    let server = app().await;
    let resp = server
        .request(axum::http::Method::OPTIONS, "/api/items")
        .header("origin", "http://localhost:5173")
        .header("access-control-request-method", "POST")
        .send()
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(
        resp.header("access-control-allow-origin"),
        Some("http://localhost:5173")
    );
    assert_eq!(
        resp.header("access-control-allow-credentials"),
        Some("true")
    );
}

// ---- request deadline + downstream clients (ADR-0025/0026/0027) -----------

#[tokio::test]
async fn downstream_clients_and_server_deadline_bind_from_application_yml() {
    use rust_boot_secrets::ExposeSecret;
    let ctx = sample_rust_boot::started_context_with(
        sample_rust_boot::config_overlaying(
            "[app.database]\nurl = \"sqlite::memory:\"\n[data]\nmigrate_on_start = false",
        ),
        Some(authenticator()),
    )
    .await;

    // http-client owns the downstreams: base URL and transport come from
    // `http-client.clients.*`; the three TLS path values come from
    // rust-boot-secrets (FileSource under `secrets/`), not from Config.
    let clients = ctx
        .get::<rust_boot_http_client::HttpClients>()
        .expect("named clients registered from application.yml");
    let jwt = clients.get("downstream-jwt").expect("downstream-jwt");
    assert_eq!(jwt.base_url(), Some("http://localhost:8082"));
    let mtls = clients.get("downstream-mtls").expect("downstream-mtls");
    assert_eq!(mtls.base_url(), Some("https://localhost:8443"));

    use rust_boot_framework::autoconfigure::http_client::TlsPath;
    let http: rust_boot_framework::autoconfigure::http_client::HttpConfig =
        ctx.config().extract_prefix("http-client").unwrap();
    let mtls_cfg = &http.clients["downstream-mtls"];
    assert_eq!(
        mtls_cfg.client_cert,
        Some(TlsPath::SecretRef("client-cert".into()))
    );
    assert_eq!(
        mtls_cfg.client_key,
        Some(TlsPath::SecretRef("client-key".into()))
    );
    assert_eq!(mtls_cfg.ca_cert, Some(TlsPath::SecretRef("ca-cert".into())));

    let secrets_cfg: rust_boot_secrets::SecretsConfig =
        ctx.config().extract_prefix("secrets").unwrap();
    assert_eq!(
        secrets_cfg.provider,
        rust_boot_secrets::SecretProvider::Files
    );
    assert_eq!(
        secrets_cfg.files.root_path,
        Some(std::path::PathBuf::from("secrets"))
    );

    let secrets = ctx
        .get_dyn::<dyn rust_boot_secrets::SecretManager + Send + Sync>()
        .expect("secret manager registered");
    for (name, expected) in [
        ("client-cert", "certs/client.crt"),
        ("client-key", "certs/client.key"),
        ("ca-cert", "certs/ca.crt"),
    ] {
        let value = secrets
            .require(&rust_boot_secrets::SecretRef::new(name))
            .await
            .unwrap();
        assert_eq!(value.expose_secret(), expected, "secret {name}");
    }

    // And the framework web deadline is read from the same file.
    let server = rust_boot_web::ServerConfig::from_config(ctx.config()).unwrap();
    assert_eq!(
        server.request_timeout(),
        Some(std::time::Duration::from_millis(50_000))
    );
}

#[tokio::test]
async fn cors_does_not_allow_unknown_origins() {
    let server = app().await;
    let resp = server
        .get("/api/items")
        .header("origin", "https://evil.example.com")
        .bearer(&token(&["acme-user"], "demo"))
        .send()
        .await;
    assert_eq!(resp.status_code(), 200);
    assert!(resp.header("access-control-allow-origin").is_none());
}
