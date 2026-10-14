use crate::{controllers, state::AppState};
use anyhow::Context;
use axum::Router;
use std::net::SocketAddr;
use tokio::net::TcpListener;

/// Compose HTTP controllers around one shared broker state.
pub fn router(state: AppState) -> Router {
    controllers::routes::router()
        .with_state(state)
}

pub async fn run(address: SocketAddr, state: AppState) -> anyhow::Result<()> {
    let listener = TcpListener::bind(address)
        .await
        .with_context(|| format!("failed to bind broker to {address}"))?;

    println!("broker listening on http://{}", listener.local_addr()?);

    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("broker server failed")
}

async fn shutdown_signal() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        eprintln!("failed to listen for Ctrl-C: {error}");
    }
}
