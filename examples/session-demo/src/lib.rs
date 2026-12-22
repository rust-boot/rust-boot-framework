//! Session-cookie authentication + CSRF sample (ADR-0022).
//!
//! One demo user table, one cookie, one CSRF token:
//!
//! ```text
//! GET  /                                  → browser harness (login + buttons)
//! POST /auth/login   {username, password}  → 200 + Set-Cookie (session, csrf)
//! GET  /auth/me                            → 200 principal (session required)
//! GET  /admin                              → 200 only for the admin role
//! POST /auth/logout                        → 204 (session + CSRF required)
//! ```
//!
//! `alice` / `password` has role `user`; `admin` / `admin` has role `admin`.
//! The password table is a demo, not a password store.
//!
//! The session cookie is opaque (a lookup key into `InMemorySessionStore`) and
//! `HttpOnly`; the CSRF cookie is deliberately readable by JavaScript so a
//! browser client can echo it in `X-CSRF-Token`. Login rotates any id the client
//! already presented (fixation defence), and logout deletes the row.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rust_boot_core::{AppContext, Config, ContextBuilder};
use rust_boot_framework::controller;
use rust_boot_security::middleware::{require_authenticated, require_csrf};
use rust_boot_security::{
    Authenticator, CsrfConfig, CsrfGuard, InMemorySessionStore, Principal, Role,
    SessionAuthenticator, SessionConfig, SessionManager, SessionStore,
};
use rust_boot_web::prelude::*;
use serde::{Deserialize, Serialize};

/// Configuration used by the sample and its tests.
const SESSION_TOML: &str = r#"
[security.session]
# Local plain-HTTP demo only. The framework default is `true`.
secure = false
ttl-secs = 1800

[security.csrf]
secure = false
"#;

/// Browser harness served at `/` (no build step): login, protected calls, and
/// a CSRF-guarded logout.
const DEMO_PAGE: &str = r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>rust-boot session demo</title>
  <style>
    body { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; margin: 2rem auto; max-width: 60rem; padding: 0 1rem; }
    section { border: 1px solid #ccc; border-radius: 8px; padding: 1rem; margin-bottom: 1rem; }
    input, button { font: inherit; padding: .35rem .5rem; margin: .15rem; }
    pre { background: #111; color: #eee; padding: 1rem; border-radius: 8px; white-space: pre-wrap; min-height: 6rem; }
    .hint { color: #666; }
  </style>
</head>
<body>
  <h1>rust-boot session demo</h1>
  <p class="hint">The session cookie is <code>HttpOnly</code>; the CSRF cookie is readable by this page.</p>

  <section>
    <h2>1. Login</h2>
    <form id="login">
      <input name="username" value="alice" autocomplete="username">
      <input name="password" value="password" type="password" autocomplete="current-password">
      <button>POST /auth/login</button>
    </form>
    <p class="hint">Try <code>alice/password</code> (role user) or <code>admin/admin</code> (role admin).</p>
  </section>

  <section>
    <h2>2. Protected calls</h2>
    <button id="me">GET /auth/me</button>
    <button id="admin">GET /admin</button>
    <button id="logout">POST /auth/logout (X-CSRF-Token)</button>
  </section>

  <pre id="out">(responses appear here)</pre>

<script>
  let csrf = "";
  const out = document.getElementById("out");

  function show(label, status, body) {
    out.textContent = `${label} → ${status}\n\n${body || "(empty body)"}`;
  }

  async function call(label, path, options = {}) {
    const response = await fetch(path, options);
    const body = await response.text();
    show(label, response.status, body);
    return { ok: response.ok, body };
  }

  document.getElementById("login").addEventListener("submit", async (event) => {
    event.preventDefault();
    const form = Object.fromEntries(new FormData(event.target));
    const result = await call("POST /auth/login", "/auth/login", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(form),
    });
    if (result.ok) {
      csrf = JSON.parse(result.body).csrfToken;
    }
  });

  document.getElementById("me").addEventListener("click", () => call("GET /auth/me", "/auth/me"));
  document.getElementById("admin").addEventListener("click", () => call("GET /admin", "/admin"));
  document.getElementById("logout").addEventListener("click", () =>
    call("POST /auth/logout", "/auth/logout", {
      method: "POST",
      headers: { "x-csrf-token": csrf },
    })
  );
</script>
</body>
</html>
"##;

/// Login body.
#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    /// Demo user name.
    pub username: String,
    /// Demo password.
    pub password: String,
}

/// Login response: the principal plus the token to echo in `X-CSRF-Token`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginResponse {
    /// Authenticated subject.
    pub subject: String,
    /// Granted roles.
    pub roles: Vec<String>,
    /// Double-submit token (also set as the readable CSRF cookie).
    pub csrf_token: String,
}

/// `/auth/me` response.
#[derive(Debug, Serialize)]
pub struct MeResponse {
    /// Authenticated subject.
    pub subject: String,
    /// Granted roles.
    pub roles: Vec<String>,
}

/// One hard-coded demo account.
struct DemoUser {
    username: &'static str,
    password: &'static str,
    roles: &'static [&'static str],
}

const USERS: &[DemoUser] = &[
    DemoUser {
        username: "alice",
        password: "password",
        roles: &["user"],
    },
    DemoUser {
        username: "admin",
        password: "admin",
        roles: &["admin"],
    },
];

/// Axum state for the public login route (the controllers use `Inject`).
#[derive(Clone)]
struct LoginState {
    manager: Arc<SessionManager>,
    csrf: Arc<CsrfGuard>,
}

/// Process config: the demo TOML over file/env/CLI sources.
#[must_use]
pub fn config() -> Config {
    Config::builder()
        .toml_str(SESSION_TOML)
        .build()
        .expect("session-demo config builds")
}

/// Deterministic config for tests (no files, env, or CLI args).
#[must_use]
pub fn test_config() -> Config {
    Config::builder()
        .no_files()
        .no_process_env()
        .no_process_args()
        .toml_str(SESSION_TOML)
        .build()
        .expect("session-demo test config builds")
}

/// Force the linker to keep the controller `linkme` entries (LLD-02 §2.4).
pub fn pin_registrations() {
    use std::any::TypeId;
    std::hint::black_box((
        TypeId::of::<AuthController>(),
        TypeId::of::<AdminController>(),
    ));
}

/// Build the graph leaves: the session store (one shared instance), the
/// authenticator, the manager, and the CSRF guard.
///
/// # Panics
/// On a malformed `security.session`/`security.csrf` section.
pub fn builder_with(config: Config) -> ContextBuilder {
    pin_registrations();

    let session_config = SessionConfig::from_config(&config).expect("security.session binds");
    let csrf_config = CsrfConfig::from_config(&config).expect("security.csrf binds");
    csrf_config.validate().expect("security.csrf is valid");

    let store: Arc<dyn SessionStore> = Arc::new(InMemorySessionStore::new());
    let manager = Arc::new(
        SessionManager::from_config(Arc::clone(&store), &session_config)
            .expect("session config is valid"),
    );
    let authenticator = Arc::new(
        SessionAuthenticator::from_config(store, &session_config).expect("session config is valid"),
    );
    let csrf = Arc::new(CsrfGuard::new(
        csrf_config,
        session_config.cookie_name.clone(),
    ));

    AppContext::builder()
        .config(config)
        .register(manager)
        .register(authenticator)
        .register(csrf)
}

/// The served router: public login, then every controller behind session auth
/// and CSRF.
///
/// # Errors
/// Propagates [`rust_boot_web::WebError`] from controller validation.
pub fn app_router(ctx: Arc<AppContext>) -> Result<Router, rust_boot_web::WebError> {
    let manager = ctx
        .get::<SessionManager>()
        .expect("SessionManager is registered");
    let csrf = ctx.get::<CsrfGuard>().expect("CsrfGuard is registered");
    let authenticator: Arc<dyn Authenticator> = ctx
        .get::<SessionAuthenticator>()
        .expect("SessionAuthenticator is registered");

    let login = Router::new()
        .route("/", get(index))
        .route("/auth/login", post(login))
        .with_state(LoginState {
            manager,
            csrf: Arc::clone(&csrf),
        });

    // Auth is outermost so an unauthenticated unsafe request is 401, not 403;
    // CSRF then runs before the handler for cookie-authenticated requests.
    let protected = rust_boot_web::build_root_router(ctx)?
        .route_layer(axum::middleware::from_fn_with_state(
            (*csrf).clone(),
            require_csrf,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            authenticator,
            require_authenticated,
        ));

    Ok(login.merge(protected))
}

/// Browser harness: a tiny page that logs in, calls the protected routes, and
/// logs out with the CSRF header. No build step, no framework.
async fn index() -> Html<&'static str> {
    Html(DEMO_PAGE)
}

/// Public login: verify the demo credentials, rotate any presented session,
/// and set the session + CSRF cookies.
async fn login(
    State(state): State<LoginState>,
    headers: HeaderMap,
    Json(request): Json<LoginRequest>,
) -> Result<Response, AppError> {
    let Some(user) = USERS
        .iter()
        .find(|user| user.username == request.username && user.password == request.password)
    else {
        return Err(AppError::Unauthorized);
    };

    let principal = Principal::new(
        user.username,
        user.roles
            .iter()
            .map(|role| Role::parse(role).expect("static demo role is valid"))
            .collect::<Vec<_>>(),
        [],
    );

    let old_id = state.manager.id_from_headers(&headers);
    let id = state
        .manager
        .rotate(old_id, principal)
        .await
        .map_err(internal)?;
    let csrf_token = state.csrf.token();

    let mut response_headers = HeaderMap::new();
    response_headers.append(
        header::SET_COOKIE,
        header_value(&state.manager.cookie_header(&id)),
    );
    response_headers.append(
        header::SET_COOKIE,
        header_value(&state.csrf.cookie_header(&csrf_token, state.manager.ttl())),
    );
    response_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

    Ok((
        StatusCode::OK,
        response_headers,
        Json(LoginResponse {
            subject: user.username.to_owned(),
            roles: user.roles.iter().map(|role| (*role).to_owned()).collect(),
            csrf_token,
        }),
    )
        .into_response())
}

/// Session-backed identity + logout controller.
pub struct AuthController;

#[controller("/auth")]
impl AuthController {
    /// The current principal, resolved from the session cookie by the
    /// middleware mounted in [`app_router`].
    #[get("/me")]
    async fn me(principal: Principal) -> Json<MeResponse> {
        Json(MeResponse {
            subject: principal.subject().to_owned(),
            roles: principal.roles().iter().map(ToString::to_string).collect(),
        })
    }

    /// Delete the session and clear both cookies. `isAuthenticated()` is 401
    /// without a session; the CSRF layer rejects a missing/wrong token with 403.
    #[post("/logout")]
    #[pre_authorize("isAuthenticated()")]
    async fn logout(
        manager: Inject<SessionManager>,
        csrf: Inject<CsrfGuard>,
        headers: HeaderMap,
    ) -> Result<Response, AppError> {
        if let Some(id) = manager.id_from_headers(&headers) {
            manager.destroy(id).await.map_err(internal)?;
        }
        let mut response_headers = HeaderMap::new();
        response_headers.append(header::SET_COOKIE, header_value(&manager.clear_cookie()));
        response_headers.append(header::SET_COOKIE, header_value(&csrf.clear_cookie()));
        Ok((StatusCode::NO_CONTENT, response_headers).into_response())
    }
}

/// Role-guarded controller: the same session principal feeds `hasRole`.
pub struct AdminController;

#[controller("/admin")]
impl AdminController {
    /// Only `admin` reaches this body; `user` gets 403 from the guard.
    #[get("")]
    #[pre_authorize("hasRole('admin')")]
    async fn admin() -> Json<serde_json::Value> {
        Json(serde_json::json!({ "scope": "admin" }))
    }
}

fn header_value(raw: &str) -> HeaderValue {
    HeaderValue::from_str(raw).expect("framework-generated cookie is a valid header value")
}

fn internal(error: impl std::fmt::Display) -> AppError {
    AppError::Internal(anyhow::anyhow!("session store: {error}"))
}
