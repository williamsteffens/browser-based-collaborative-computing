//! WebSocket endpoint for providers.

use crate::{
    services::{ServiceError, providers, work},
    state::AppState,
};
use axum::{
    Router,
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
    routing::get,
};
use transport::websocket::{BrokerMessage, ProviderMessage};
use uuid::Uuid;

/// The one WebSocket route: GET /ws.
pub fn router() -> Router<AppState> {
    Router::new().route("/ws", get(upgrade))
}

/// Accepts the switch from HTTP to WebSocket and hands the socket to `serve`.
async fn upgrade(
    upgrade: WebSocketUpgrade,
    State(state): State<AppState>,
) -> Response {
    upgrade.on_upgrade(move |socket| serve(socket, state))
}

/// Talks to one provider for as long as it stays connected.
async fn serve(mut socket: WebSocket, state: AppState) {
    let mut worker_id = None;
    loop {
        let message = match socket.recv().await {
            Some(Ok(message)) => message,
            Some(Err(error)) => {
                tracing::warn!(?worker_id, %error, "provider connection lost");
                break;
            }
            None => break,
        };
        let text = match message {
            Message::Text(text) => text,
            Message::Close(_) => break,
            _ => continue,
        };

        let reply = match serde_json::from_str::<ProviderMessage>(&text) {
            Ok(request) => {
                let sender = sender_of(&request);
                match worker_id {
                    // The connection belongs to one worker
                    Some(owner) if owner != sender => BrokerMessage::Error {
                        status: 403,
                        message: format!(
                            "this connection belongs to worker {owner}"
                        ),
                    },
                    _ => {
                        let reply = dispatch(&state, request).await;
                        if !matches!(reply, BrokerMessage::Error { .. }) {
                            worker_id = Some(sender);
                        }
                        reply
                    }
                }
            }
            Err(error) => BrokerMessage::Error {
                status: 400,
                message: format!("invalid message: {error}"),
            },
        };

        let json = serde_json::to_string(&reply).unwrap();
        if socket.send(Message::text(json)).await.is_err() {
            break;
        }
    }

    if let Some(worker_id) = worker_id {
        providers::disconnect(&state, worker_id).await;
    }
}

/// Reads the worker id out of a message, wherever that variant keeps it.
fn sender_of(message: &ProviderMessage) -> Uuid {
    match message {
        ProviderMessage::Register(registration) => registration.worker_id,
        ProviderMessage::Heartbeat { worker_id }
        | ProviderMessage::Claim { worker_id } => *worker_id,
        ProviderMessage::Submit(result) => result.worker_id,
    }
}

/// Calls the same service the matching HTTP route uses, and wraps the answer.
async fn dispatch(state: &AppState, request: ProviderMessage) -> BrokerMessage {
    match request {
        ProviderMessage::Register(registration) => {
            let info = providers::register(state, registration).await;
            BrokerMessage::Registered(info)
        }
        ProviderMessage::Heartbeat { worker_id } => {
            match providers::heartbeat(state, worker_id).await {
                Ok(()) => BrokerMessage::HeartbeatAck,
                Err(error) => error_reply(error),
            }
        }
        ProviderMessage::Claim { worker_id } => {
            match work::claim(state, worker_id).await {
                Ok(work) => BrokerMessage::Work(work),
                Err(error) => error_reply(error),
            }
        }
        ProviderMessage::Submit(result) => {
            match work::complete(state, result).await {
                Ok(()) => BrokerMessage::Accepted,
                Err(error) => error_reply(error),
            }
        }
    }
}

/// Reuses the HTTP status codes for errors from the services.
fn error_reply(error: ServiceError) -> BrokerMessage {
    let (status, message) = super::routes::service_error(error);
    BrokerMessage::Error {
        status: status.as_u16(),
        message,
    }
}
