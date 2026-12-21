//! Entry point for the session-cookie demo.

use std::sync::Arc;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fatal: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let context = Arc::new(session_demo::builder_with(session_demo::config()).build()?);
    let app = session_demo::app_router(context)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3001").await?;
    println!("session-demo listening on http://127.0.0.1:3001");
    axum::serve(listener, app).await?;
    Ok(())
}
