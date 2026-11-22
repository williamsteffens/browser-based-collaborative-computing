use std::time::Duration;

use async_trait::async_trait;
use protocol::{BlobRef, WorkResult, WorkUnit, WorkerRegistration};
use reqwest::{Client, Response, Url};
use uuid::Uuid;

use crate::{ProviderTransport, TransportError, TransportInfo, TransportKind};

/// HTTP implementation of provider operations.
/// Applications own their poll timing.
pub struct HttpPolling {
    base: Url,
    client: Client,
}

impl HttpPolling {
    pub fn new(broker: &str) -> Result<Self, TransportError> {
        let mut base = Url::parse(broker).map_err(|error| {
            TransportError::Configuration(error.to_string())
        })?;

        if !matches!(base.scheme(), "http" | "https")
            || base.host_str().is_none()
        {
            return Err(TransportError::Configuration(
                "broker URL must use http or https".into(),
            ));
        }

        if base.query().is_some() || base.fragment().is_some() {
            return Err(TransportError::Configuration(
                "broker URL must not contain a query or fragment".into(),
            ));
        }

        // Preserve an optional deployment prefix when joining API paths.
        base.set_path(&format!("{}/", base.path().trim_end_matches('/')));
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(connection_error)?;

        Ok(Self { base, client })
    }

    fn endpoint(&self, path: &str) -> Result<Url, TransportError> {
        self.base
            .join(path)
            .map_err(|error| TransportError::Configuration(error.to_string()))
    }

    async fn download(&self, path: &str) -> Result<Vec<u8>, TransportError> {
        let response = self
            .client
            .get(self.endpoint(path)?)
            .send()
            .await
            .map_err(connection_error)?;

        let response = check_response(response).await?;

        response
            .bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(protocol_error)
    }

    /// Checks GET /transports for this transport.
    pub(crate) async fn verify_supports(
        &self,
        kind: TransportKind,
    ) -> Result<(), TransportError> {
        let response = self
            .client
            .get(self.endpoint("transports")?)
            .send()
            .await
            .map_err(connection_error)?;

        let response = check_response(response).await?;

        let info: TransportInfo =
            response.json().await.map_err(protocol_error)?;
        if !info.supported.contains(&kind) {
            return Err(TransportError::Unsupported(format!(
                "broker does not support the selected transport: {kind}"
            )));
        }

        Ok(())
    }
}

#[async_trait]
impl ProviderTransport for HttpPolling {
    async fn verify_broker(&self) -> Result<(), TransportError> {
        self.verify_supports(TransportKind::HttpPolling).await
    }

    async fn register(
        &self,
        registration: &WorkerRegistration,
    ) -> Result<(), TransportError> {
        let response = self
            .client
            .post(self.endpoint("providers/register")?)
            .json(registration)
            .send()
            .await
            .map_err(connection_error)?;
        check_response(response).await?;

        Ok(())
    }

    async fn heartbeat(&self, worker_id: Uuid) -> Result<(), TransportError> {
        let path = format!("providers/{worker_id}/heartbeat");
        let response = self
            .client
            .post(self.endpoint(&path)?)
            .send()
            .await
            .map_err(connection_error)?;
        check_response(response).await?;

        Ok(())
    }

    async fn claim(
        &self,
        worker_id: Uuid,
    ) -> Result<Option<WorkUnit>, TransportError> {
        let path = format!("providers/{worker_id}/work");
        let response = self
            .client
            .get(self.endpoint(&path)?)
            .send()
            .await
            .map_err(connection_error)?;

        check_response(response)
            .await?
            .json()
            .await
            .map_err(protocol_error)
    }

    async fn submit(&self, result: &WorkResult) -> Result<(), TransportError> {
        let response = self
            .client
            .post(self.endpoint("results")?)
            .json(result)
            .send()
            .await
            .map_err(connection_error)?;

        check_response(response).await?;

        Ok(())
    }

    async fn fetch_blob(
        &self,
        blob: &BlobRef,
    ) -> Result<Vec<u8>, TransportError> {
        let response = self
            .client
            .get(self.endpoint(&format!("blobs/{}", blob.blob_id))?)
            .send()
            .await
            .map_err(connection_error)?;
        let mut response = check_response(response).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) =
            response.chunk().await.map_err(protocol_error)?
        {
            if (bytes.len() + chunk.len()) as u64 > blob.size {
                return Err(TransportError::Protocol("oversized blob".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() as u64 != blob.size {
            return Err(TransportError::Protocol("truncated blob".into()));
        }
        Ok(bytes)
    }

    async fn upload_output(
        &self,
        worker_id: Uuid,
        work_id: Uuid,
        stream: &str,
        bytes: Vec<u8>,
    ) -> Result<BlobRef, TransportError> {
        let path =
            format!("providers/{worker_id}/work/{work_id}/outputs/{stream}",);
        let response = self
            .client
            .post(self.endpoint(&path)?)
            .header("Content-Type", "application/octet-stream")
            .body(bytes)
            .send()
            .await
            .map_err(connection_error)?;
        check_response(response)
            .await?
            .json()
            .await
            .map_err(protocol_error)
    }

    async fn fetch_module(
        &self,
        hash: &str,
    ) -> Result<Vec<u8>, TransportError> {
        self.download(&format!("modules/{hash}")).await
    }
}

async fn check_response(
    response: Response,
) -> Result<Response, TransportError> {
    if response.status().is_success() {
        return Ok(response);
    }

    let status = response.status().as_u16();

    let details = response
        .text()
        .await
        .unwrap_or_else(|error| error.to_string());

    Err(TransportError::Http { status, details })
}

fn connection_error(error: reqwest::Error) -> TransportError {
    TransportError::Connection(error.to_string())
}

fn protocol_error(error: reqwest::Error) -> TransportError {
    TransportError::Protocol(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_broker_urls_without_losing_a_deployment_prefix() {
        for base in [
            "http://localhost:42069/broker",
            "http://localhost:42069/broker/",
        ] {
            let transport = HttpPolling::new(base).unwrap();
            assert_eq!(
                transport.endpoint("providers/register").unwrap().as_str(),
                "http://localhost:42069/broker/providers/register"
            );
        }
    }

    #[test]
    fn rejects_invalid_broker_urls_before_connecting() {
        for base in [
            "not-a-url",
            "ftp://localhost",
            "http://localhost?x=1",
            "http://localhost/#x",
        ] {
            assert!(HttpPolling::new(base).is_err());
        }
    }
}
