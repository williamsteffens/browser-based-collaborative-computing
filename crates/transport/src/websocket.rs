//! WebSocket transport between provider and broker.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use protocol::{WorkResult, WorkUnit, WorkerInfo, WorkerRegistration};
use serde::{Deserialize, Serialize};
use tokio::{net::TcpStream, sync::Mutex};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{self, Message},
};
use uuid::Uuid;

use crate::{ProviderTransport, TransportError};

/// What the provider can send.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum ProviderMessage {
    Register(WorkerRegistration),
    Heartbeat { worker_id: Uuid },
    Claim { worker_id: Uuid },
    Submit(WorkResult),
}

/// What the broker answers.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum BrokerMessage {
    Registered(WorkerInfo),
    HeartbeatAck,
    Work(Option<WorkUnit>),
    Accepted,
    Error { status: u16, message: String },
}

/// One open connection to the broker.
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How long to wait for the broker before giving up.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Provider side of the WebSocket transport.
pub struct WebSocketTransport {
    url: String,
    socket: Mutex<Option<Socket>>,
}

impl WebSocketTransport {
    /// Turns the broker address into the address of its /ws endpoint.
    pub fn new(broker: &str) -> Self {
        // http://127.0.0.1:42069  ->  ws://127.0.0.1:42069/ws
        let url = format!("{}/ws", broker.replacen("http", "ws", 1));
        Self {
            url,
            socket: Mutex::new(None),
        }
    }

    /// Sends one message and waits for the one reply.
    async fn call(
        &self,
        message: ProviderMessage,
    ) -> Result<BrokerMessage, TransportError> {
        // 1. Take the lock. Only one call uses the connection at a time.
        let mut guard = self.socket.lock().await;

        // 2. Connect the first time, but wait at most TIMEOUT.
        if guard.is_none() {
            let connecting = tokio_tungstenite::connect_async(&self.url);
            let (socket, _) = tokio::time::timeout(TIMEOUT, connecting)
                .await
                .map_err(|_| timed_out("connecting to the broker"))?
                .map_err(connection_error)?;
            *guard = Some(socket);
        }
        let socket = guard.as_mut().unwrap();

        // 3. Send and receive. A connection error means the socket may be
        //    broken, so drop it and let the next call connect again. An
        //    error *reply* from the broker (404, 409) is a normal answer.
        let result = exchange(socket, message).await;
        if matches!(result, Err(TransportError::Connection(_))) {
            *guard = None;
        }
        result
    }
}

/// Sends one message as JSON text and reads the one reply.
async fn exchange(
    socket: &mut Socket,
    message: ProviderMessage,
) -> Result<BrokerMessage, TransportError> {
    let json = serde_json::to_string(&message).map_err(protocol_error)?;
    socket
        .send(Message::text(json))
        .await
        .map_err(connection_error)?;

    // Wait for the reply, but at most TIMEOUT.
    let received = tokio::time::timeout(TIMEOUT, socket.next())
        .await
        .map_err(|_| timed_out("waiting for the broker"))?;

    match received {
        Some(Ok(Message::Text(text))) => {
            match serde_json::from_str(&text).map_err(protocol_error)? {
                BrokerMessage::Error { status, message } => {
                    Err(TransportError::Http {
                        status,
                        details: message,
                    })
                }
                reply => Ok(reply),
            }
        }
        _ => Err(TransportError::Connection(
            "broker closed the connection".into(),
        )),
    }
}

fn timed_out(what: &str) -> TransportError {
    TransportError::Connection(format!("timed out {what}"))
}

fn connection_error(error: tungstenite::Error) -> TransportError {
    TransportError::Connection(error.to_string())
}

fn protocol_error(error: serde_json::Error) -> TransportError {
    TransportError::Protocol(error.to_string())
}

// The five operations the provider needs, each sent through `call`.
#[async_trait]
impl ProviderTransport for WebSocketTransport {
    async fn verify_broker(&self) -> Result<(), TransportError> {
        Ok(())
    }

    async fn register(
        &self,
        registration: &WorkerRegistration,
    ) -> Result<(), TransportError> {
        self.call(ProviderMessage::Register(registration.clone()))
            .await?;
        Ok(())
    }

    async fn heartbeat(&self, worker_id: Uuid) -> Result<(), TransportError> {
        self.call(ProviderMessage::Heartbeat { worker_id }).await?;
        Ok(())
    }

    async fn claim(
        &self,
        worker_id: Uuid,
    ) -> Result<Option<WorkUnit>, TransportError> {
        match self.call(ProviderMessage::Claim { worker_id }).await? {
            BrokerMessage::Work(work) => Ok(work),
            _ => Ok(None),
        }
    }

    async fn submit(&self, result: &WorkResult) -> Result<(), TransportError> {
        self.call(ProviderMessage::Submit(result.clone())).await?;
        Ok(())
    }
}
