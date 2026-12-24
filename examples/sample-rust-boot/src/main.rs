//! Process boundary: install observability, build the graph, serve.

use std::sync::Arc;

use rust_boot_core::AppContext;

// Heap profiler for the perf harness (perf/README.md). Only linked with
// `--features dhat-heap`; zero cost in normal builds.
#[cfg(feature = "dhat-heap")]
#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    // Written on graceful shutdown (Ctrl-C). `DHAT_OUT` selects the file path.
    #[cfg(feature = "dhat-heap")]
    let _dhat = {
        let out = std::env::var("DHAT_OUT").unwrap_or_else(|_| "dhat-heap.json".to_owned());
        dhat::Profiler::builder().file_name(out).build()
    };

    // ADR-0021: bind `observability.*` from the merged config (application.yml
    // plus env/CLI overrides) before installing the subscriber. The sqlx/ORM
    // noise filter lives in application.yml, not in code.
    let config = sample_rust_boot::config();
    let obs: rust_boot_observability::ObservabilityConfig =
        config.extract_prefix("observability").unwrap_or_default();
    let _obs = rust_boot_observability::init(&obs).expect("observability pipeline installs");

    match rust_boot_framework::run_with(sample_rust_boot::builder_with(config).await, serve).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fatal: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn serve(ctx: Arc<AppContext>) {
    // `ctx.start()` (and therefore the SeaORM migration) has completed before
    // this body runs. Seeding is deliberately an app concern, like Spring's
    // `CommandLineRunner`, not a framework hook.
    if let Err(e) = sample_rust_boot::seed(&ctx).await {
        eprintln!("seed failed: {e}");
        return;
    }

    let app = match sample_rust_boot::app_router(Arc::clone(&ctx)) {
        Ok(app) => app,
        Err(e) => {
            eprintln!("web: router build failed: {e}");
            return;
        }
    };

    let port = ctx
        .get::<sample_rust_boot::config::AppConfig>()
        .map(|cfg| cfg.server.port)
        .unwrap_or(8080);
    let bind = format!("0.0.0.0:{port}");
    let listener = match tokio::net::TcpListener::bind(&bind).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("web: bind {bind} failed: {e}");
            return;
        }
    };
    println!("sample-rust-boot listening on http://{bind}  (Ctrl-C to stop)");

    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("web: serve error: {e}");
    }
}
