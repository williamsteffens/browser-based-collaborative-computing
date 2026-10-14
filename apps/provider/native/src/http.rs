use protocol::{WorkResult, WorkUnit, WorkerRegistration};
use std::time::Duration;
use uuid::Uuid;

pub struct BrokerClient {
    base: String,
    client: reqwest::Client,
}

impl BrokerClient {
    pub fn new(base: &str) -> anyhow::Result<Self> {
        let url = reqwest::Url::parse(base)?;
        
        anyhow::ensure!(
            matches!(url.scheme(), "http" | "https"),
            "broker URL must use http or https"
        );

        Ok(Self {
            base: base.trim_end_matches('/').to_owned(),
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()?,
        })
    }

    pub async fn register(&self, registration: &WorkerRegistration) -> Result<(), reqwest::Error> {
        self.client
            .post(format!("{}/providers/register", self.base))
            .json(registration)
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn claim(&self, id: Uuid) -> Result<Option<WorkUnit>, reqwest::Error> {
        self.client
            .get(format!("{}/providers/{id}/work", self.base))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }

    pub async fn submit(&self, result: &WorkResult) -> Result<(), reqwest::Error> {
        self.client
            .post(format!("{}/results", self.base))
            .json(result)
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}
