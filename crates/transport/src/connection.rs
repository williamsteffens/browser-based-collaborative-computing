use std::{fmt, str::FromStr};

use async_trait::async_trait;
use protocol::{BlobRef, WorkResult, WorkUnit, WorkerRegistration};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    TransportError, http_polling::HttpPolling, websocket::WebSocketTransport,
};

/// Implemented transports only. Both CLIs use this parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransportKind {
    HttpPolling,
    #[serde(rename = "websocket")]
    WebSocket,
}

impl fmt::Display for TransportKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpPolling => formatter.write_str("http-polling"),
            Self::WebSocket => formatter.write_str("websocket"),
        }
    }
}

impl FromStr for TransportKind {
    type Err = TransportError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "http-polling" => Ok(Self::HttpPolling),
            "websocket" => Ok(Self::WebSocket),
            _ => Err(TransportError::Unsupported(format!(
                concat!(
                    "transport '{}' is not implemented; ",
                    "available: http-polling, websocket"
                ),
                value
            ))),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TransportInfo {
    pub supported: Vec<TransportKind>,
}

/// Provider operations, independent of HTTP status types or socket APIs.
#[async_trait]
pub trait ProviderTransport: Send + Sync {
    async fn verify_broker(&self) -> Result<(), TransportError>;
    async fn register(
        &self,
        registration: &WorkerRegistration,
    ) -> Result<(), TransportError>;
    async fn heartbeat(&self, worker_id: Uuid) -> Result<(), TransportError>;
    async fn claim(
        &self,
        worker_id: Uuid,
    ) -> Result<Option<WorkUnit>, TransportError>;
    async fn submit(&self, result: &WorkResult) -> Result<(), TransportError>;
    async fn fetch_blob(
        &self,
        blob: &BlobRef,
    ) -> Result<Vec<u8>, TransportError>;
    async fn upload_output(
        &self,
        worker_id: Uuid,
        work_id: Uuid,
        stream: &str,
        bytes: Vec<u8>,
    ) -> Result<BlobRef, TransportError>;
    async fn fetch_module(&self, hash: &str)
    -> Result<Vec<u8>, TransportError>;
}

pub fn connect(
    kind: TransportKind,
    broker: &str,
) -> Result<Box<dyn ProviderTransport>, TransportError> {
    match kind {
        TransportKind::HttpPolling => Ok(Box::new(HttpPolling::new(broker)?)),
        TransportKind::WebSocket => {
            Ok(Box::new(WebSocketTransport::new(broker)?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_implemented_transports_can_be_selected() {
        assert_eq!(
            "http-polling".parse::<TransportKind>().unwrap(),
            TransportKind::HttpPolling
        );
        assert_eq!(
            "websocket".parse::<TransportKind>().unwrap(),
            TransportKind::WebSocket
        );
        for name in ["webtransport", "in-memory", "invalid"] {
            assert!(
                name.parse::<TransportKind>()
                    .unwrap_err()
                    .to_string()
                    .contains("not implemented")
            );
        }
    }
}
