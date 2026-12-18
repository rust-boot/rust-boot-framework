//! The `web-demo` binary: install observability, then run the library's graph.
//!
//! Everything the demo *is* lives in [`lib`](web_demo) — the components,
//! controllers, health indicators, config, and router composition — so
//! `tests/app.rs` can drive the same objects in-process. This file stays thin on
//! purpose: it is the process boundary.
//!
//! ```sh
//! cargo run -p web-demo
//! curl localhost:3000/hello/world
//! ```
//!
//! See the crate docs for the full curl tour and what each increment added.

#[tokio::main]
async fn main() -> std::process::ExitCode {
    // Increment 8: install the observability pipeline FIRST so startup logs and
    // every request span are captured. Deliberately in the *binary*, not the
    // library: subscriber/recorder installation is once-per-process, so a test
    // that imported it from `web_demo::builder()` would fight its siblings.
    // ADR-0021: the pipeline's shape comes from `observability.*` in
    // application.yml (env/CLI overrides included) instead of a hardcoded
    // struct. No otlp-endpoint ⇒ local-only tracing (spans still carry real W3C
    // ids — increment-8 plan D7). RUST_LOG overrides the filter.
    let config = web_demo::config();
    let obs: rust_boot_observability::ObservabilityConfig =
        config.extract_prefix("observability").unwrap_or_default();
    let _obs = rust_boot_observability::init(&obs).expect("observability pipeline installs");

    match rust_boot_framework::run_with(web_demo::builder_with(config).await, serve).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            // `ExitCode`, not `std::process::exit`: exit() skips destructors, and
            // `_obs` is still in scope here — its Drop is what force-flushes the
            // tracer provider (rust-boot-observability `ObservabilityGuard`).
            // Calling exit(1) would therefore discard the very spans that explain
            // why startup failed.
            eprintln!("fatal: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn serve(ctx: std::sync::Arc<rust_boot_core::AppContext>) {
    // Validate controller DI edges, assemble + layer the router, and nest the
    // actuator (mounting that router *is* the opt-in — increment 10).
    let app = match web_demo::app_router(ctx) {
        Ok(app) => app,
        Err(e) => {
            eprintln!("web: router build failed: {e}");
            return;
        }
    };

    let listener = match tokio::net::TcpListener::bind("127.0.0.1:3000").await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("web: bind failed: {e}");
            return;
        }
    };
    println!("web-demo listening on http://127.0.0.1:3000  (Ctrl-C to stop)");

    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("web: serve error: {e}");
    }
}
