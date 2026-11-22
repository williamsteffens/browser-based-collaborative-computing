use crate::{controllers, state::AppState};
use anyhow::Context;
use axum::{
    Router,
    extract::Request,
    middleware::{self, Next},
    response::Response,
};
use std::net::SocketAddr;
use tokio::net::TcpListener;

/// Compose HTTP controllers around one shared broker state.
/// Exposes the broker API and serves the provider web interface.
pub fn router(state: AppState) -> Router {
    router_for_transport(state, transport::TransportKind::HttpPolling)
}

pub fn router_for_transport(
    state: AppState,
    kind: transport::TransportKind,
) -> Router {
    let web_root = std::env::var_os("BROKER_PROVIDER_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../provider/web/dist")
        });

    use transport::TransportKind::{HttpPolling, WebSocket};

    let (api, supported) = match kind {
        HttpPolling => (controllers::routes::router(), vec![HttpPolling]),
        // /ws on top of the HTTP routes.
        WebSocket => (
            controllers::routes::router()
                .merge(controllers::websocket::router()),
            vec![HttpPolling, WebSocket],
        ),
    };

    api.route(
        "/transports",
        axum::routing::get(move || {
            let supported = supported.clone();
            async move { axum::Json(transport::TransportInfo { supported }) }
        }),
    )
    .nest_service("/provider", tower_http::services::ServeDir::new(web_root))
    .with_state(state)
    .layer(middleware::from_fn(log_request))
}

async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let started = std::time::Instant::now();

    tracing::debug!(%method, %path, "HTTP request received");
    let response = next.run(request).await;

    tracing::debug!(
        %method,
        %path,
        status = response.status().as_u16(),
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        "HTTP response sent"
    );
    response
}

pub async fn run(
    address: SocketAddr,
    state: AppState,
    kind: transport::TransportKind,
) -> anyhow::Result<()> {
    tracing::debug!(%address, "binding HTTP listener");
    let listener = TcpListener::bind(address)
        .await
        .with_context(|| format!("failed to bind broker to {address}"))?;

    tracing::info!(
        address = %listener.local_addr()?,
        transport = %kind,
        "broker listening"
    );

    let reaper_state = state.clone();
    // Reap expired work leases in the background while the broker is serving requests.
    let reaper = tokio::spawn(async move {
        let mut interval =
            tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            interval.tick().await;
            if let Err(error) =
                crate::services::work::reap_expired(&reaper_state).await
            {
                tracing::error!(?error, "failed to reap expired work");
            }
        }
    });

    let server_result =
        axum::serve(listener, router_for_transport(state, kind))
            .with_graceful_shutdown(shutdown_signal())
            .await
            .context("broker server failed");
    reaper.abort();
    server_result?;
    tracing::info!("broker stopped");

    Ok(())
}

async fn shutdown_signal() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(%error, "failed to listen for Ctrl-C");
    }
    tracing::info!("shutdown requested");
}
