//! WebSocket transport between provider and broker.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use protocol::{BlobRef, WorkResult, WorkUnit, WorkerInfo, WorkerRegistration};
use serde::{Deserialize, Serialize};
use tokio::{net::TcpStream, sync::Mutex};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{self, Message},
};
use uuid::Uuid;

use crate::{
    ProviderTransport, TransportError, TransportKind, http_polling::HttpPolling,
};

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

/// Max wait for the broker.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Provider side of the WebSocket transport.
pub struct WebSocketTransport {
    url: String,
    socket: Mutex<Option<Socket>>,
    http: HttpPolling,
}

impl WebSocketTransport {
    /// Builds the /ws address.
    pub fn new(broker: &str) -> Result<Self, TransportError> {
        let url = format!("{}/ws", broker.replacen("http", "ws", 1));
        Ok(Self {
            url,
            socket: Mutex::new(None),
            http: HttpPolling::new(broker)?,
        })
    }

    /// One message out, one reply back.
    async fn call(
        &self,
        message: ProviderMessage,
    ) -> Result<BrokerMessage, TransportError> {
        let mut guard = self.socket.lock().await;

        let mut socket = match guard.take() {
            Some(socket) => socket,
            None => {
                let connecting = tokio_tungstenite::connect_async(&self.url);
                tokio::time::timeout(TIMEOUT, connecting)
                    .await
                    .map_err(|_| timed_out("connecting to the broker"))?
                    .map_err(connection_error)?
                    .0
            }
        };

        let result = exchange(&mut socket, message).await;
        if !matches!(result, Err(TransportError::Connection(_))) {
            *guard = Some(socket);
        }
        result
    }
}

/// Sends the message and reads the reply.
async fn exchange(
    socket: &mut Socket,
    message: ProviderMessage,
) -> Result<BrokerMessage, TransportError> {
    let json = serde_json::to_string(&message).map_err(protocol_error)?;
    socket
        .send(Message::text(json))
        .await
        .map_err(connection_error)?;

    let text = tokio::time::timeout(TIMEOUT, next_text(socket))
        .await
        .map_err(|_| timed_out("waiting for the broker"))??;

    match serde_json::from_str(&text).map_err(protocol_error)? {
        BrokerMessage::Error { status, message } => Err(TransportError::Http {
            status,
            details: message,
        }),
        reply => Ok(reply),
    }
}

async fn next_text(socket: &mut Socket) -> Result<String, TransportError> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => return Ok(text.to_string()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(Message::Binary(_))) => {
                return Err(TransportError::Protocol(
                    "expected a text message".into(),
                ));
            }
            Some(Err(error)) => return Err(connection_error(error)),
            _ => {
                return Err(TransportError::Connection(
                    "broker closed the connection".into(),
                ));
            }
        }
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

#[async_trait]
impl ProviderTransport for WebSocketTransport {
    /// Checks that the broker runs websocket.
    async fn verify_broker(&self) -> Result<(), TransportError> {
        self.http.verify_supports(TransportKind::WebSocket).await
    }

    async fn register(
        &self,
        registration: &WorkerRegistration,
    ) -> Result<(), TransportError> {
        match self
            .call(ProviderMessage::Register(registration.clone()))
            .await?
        {
            BrokerMessage::Registered(_) => Ok(()),
            reply => Err(TransportError::Protocol(format!(
                "expected Registered, got {reply:?}"
            ))),
        }
    }

    async fn heartbeat(&self, worker_id: Uuid) -> Result<(), TransportError> {
        match self.call(ProviderMessage::Heartbeat { worker_id }).await? {
            BrokerMessage::HeartbeatAck => Ok(()),
            reply => Err(TransportError::Protocol(format!(
                "expected HeartbeatAck, got {reply:?}"
            ))),
        }
    }

    async fn claim(
        &self,
        worker_id: Uuid,
    ) -> Result<Option<WorkUnit>, TransportError> {
        match self.call(ProviderMessage::Claim { worker_id }).await? {
            BrokerMessage::Work(work) => Ok(work),
            reply => Err(TransportError::Protocol(format!(
                "expected Work, got {reply:?}"
            ))),
        }
    }

    async fn submit(&self, result: &WorkResult) -> Result<(), TransportError> {
        match self.call(ProviderMessage::Submit(result.clone())).await? {
            BrokerMessage::Accepted => Ok(()),
            reply => Err(TransportError::Protocol(format!(
                "expected Accepted, got {reply:?}"
            ))),
        }
    }

    /// Modules are fetched over HTTP.
    async fn fetch_module(
        &self,
        hash: &str,
    ) -> Result<Vec<u8>, TransportError> {
        self.http.fetch_module(hash).await
    }

    async fn fetch_blob(
        &self,
        blob: &BlobRef,
    ) -> Result<Vec<u8>, TransportError> {
        self.http.fetch_blob(blob).await
    }

    async fn upload_output(
        &self,
        worker_id: Uuid,
        work_id: Uuid,
        stream: &str,
        bytes: Vec<u8>,
    ) -> Result<BlobRef, TransportError> {
        self.http
            .upload_output(worker_id, work_id, stream, bytes)
            .await
    }
}
