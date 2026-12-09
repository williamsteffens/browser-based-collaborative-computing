use crate::{controllers, state::AppState, traffic};
use anyhow::Context;
use axum::{
    Router,
    extract::Request,
    http::{Extensions, HeaderMap, StatusCode, Version, header},
    middleware::{self, Next},
    response::Response,
};
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tower_http::compression::{
    CompressionLayer,
    predicate::{DefaultPredicate, Predicate},
};

/// Response compression for module and blob downloads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Compression {
    #[default]
    None,
    Gzip,
}

/// Compose HTTP controllers around one shared broker state.
/// Exposes the broker API and serves the provider web interface.
pub fn router(state: AppState) -> Router {
    router_for_transport(state, transport::TransportKind::HttpPolling)
}

pub fn router_for_transport(
    state: AppState,
    kind: transport::TransportKind,
) -> Router {
    router_with(state, kind, Compression::None)
}

pub fn router_with(
    state: AppState,
    kind: transport::TransportKind,
    compression: Compression,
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

    // Only binary payloads (modules, blobs, outputs) are compressed, and
    // only for clients that send Accept-Encoding: gzip. Added before the
    // provider web interface so its assets are never compressed.
    let api = match compression {
        Compression::None => api,
        Compression::Gzip => api.layer(
            CompressionLayer::new()
                .compress_when(DefaultPredicate::new().and(binary_payload)),
        ),
    };

    api.route(
        "/transports",
        axum::routing::get(move || {
            let supported = supported.clone();
            async move { axum::Json(transport::TransportInfo { supported }) }
        }),
    )
    .route("/traffic", axum::routing::get(traffic::report))
    .nest_service("/provider", tower_http::services::ServeDir::new(web_root))
    .with_state(state.clone())
    // Outside the compression layer, so it counts compressed bytes.
    .layer(middleware::from_fn_with_state(state, traffic::count))
    .layer(middleware::from_fn(log_request))
}

fn binary_payload(
    _status: StatusCode,
    _version: Version,
    headers: &HeaderMap,
    _extensions: &Extensions,
) -> bool {
    matches!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/octet-stream" | "application/wasm")
    )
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
    compression: Compression,
) -> anyhow::Result<()> {
    tracing::debug!(%address, "binding HTTP listener");
    let listener = TcpListener::bind(address)
        .await
        .with_context(|| format!("failed to bind broker to {address}"))?;

    tracing::info!(
        address = %listener.local_addr()?,
        transport = %kind,
        ?compression,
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
        axum::serve(listener, router_with(state, kind, compression))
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
