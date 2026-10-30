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
    // The provider on this connection, taken from its last accepted
    // message, so we know who left when the connection closes.
    let mut worker_id = None;

    // 1. Wait for the next message. None means the connection is gone.
    while let Some(Ok(message)) = socket.recv().await {
        // 2. We only understand text frames. Skip pings, stop on close.
        let text = match message {
            Message::Text(text) => text,
            Message::Close(_) => break,
            _ => continue,
        };

        // 3. Parse the JSON and work out the reply.
        let reply = match serde_json::from_str::<ProviderMessage>(&text) {
            Ok(request) => {
                let sender = sender_of(&request);
                let reply = dispatch(&state, request).await;
                // A rejected request (unknown worker, ...) says nothing
                // about who owns this connection.
                if !matches!(reply, BrokerMessage::Error { .. }) {
                    worker_id = Some(sender);
                }
                reply
            }
            Err(error) => BrokerMessage::Error {
                status: 400,
                message: format!("invalid message: {error}"),
            },
        };

        // 4. Send the reply back as JSON text.
        let json = serde_json::to_string(&reply).unwrap();
        if socket.send(Message::text(json)).await.is_err() {
            break;
        }
    }

    // 5. The connection is gone. Mark the provider offline right away.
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

/// Reuses the HTTP status codes (400/404/409) for errors from the services.
fn error_reply(error: ServiceError) -> BrokerMessage {
    let (status, message) = super::routes::service_error(error);
    BrokerMessage::Error {
        status: status.as_u16(),
        message,
    }
}
