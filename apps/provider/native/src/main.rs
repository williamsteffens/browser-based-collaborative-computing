mod compute;
mod http;
mod cli;

use clap::Parser;
use protocol::{JobResult, WorkResult, WorkerRegistration};
use std::{num::NonZeroU64, time::Duration};
use cli::{Cli};
use uuid::Uuid;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    
    let broker = http::BrokerClient::new(&cli.broker)?;
    
    let registration = WorkerRegistration {
        worker_id: Uuid::new_v4(),
        hostname: std::env::var("HOSTNAME").unwrap_or_else(|_| "native".into()),
        supports_wasm: false,
    };

    let delay = Duration::from_millis(cli.poll_interval_ms.get());
    
    println!(
        "provider {} connecting to {}",
        registration.worker_id, cli.broker
    );

    loop {
        match broker.register(&registration).await {
            Ok(()) => break,
            Err(error) => eprintln!("registration failed: {error}"),
        }
        tokio::time::sleep(delay).await;
    }

    let mut pending = None;
    
    loop {
        if let Some(result) = &pending {
            match broker.submit(result).await {
                Ok(()) => {
                    println!("result submitted");
                    pending = None;
                }

                Err(error) if error.status() == Some(reqwest::StatusCode::CONFLICT) => {
                    eprintln!("assignment no longer active: {error}");
                    pending = None;
                }

                Err(error) => eprintln!("result submission failed; retrying: {error}"),
            }
        } else {
            match broker.claim(registration.worker_id).await {
                Ok(Some(work)) => {
                    println!("executing job {}", work.job_id);
                    let (success, result) = match compute::execute(&work) {
                        Ok(result) => (true, result),
                        Err(error) => (false, serde_json::json!({"error": error.to_string()})),
                    };
                    pending = Some(WorkResult {
                        worker_id: registration.worker_id,
                        work_id: work.id,
                        output: JobResult {
                            job_id: work.job_id,
                            success,
                            result,
                        },
                    });
                    continue;
                }

                Ok(None) => {}
                
                Err(error) if error.status() == Some(reqwest::StatusCode::NOT_FOUND) => {
                    if let Err(error) = broker.register(&registration).await {
                        eprintln!("re-registration failed: {error}");
                    }
                }

                Err(error) => eprintln!("work polling failed: {error}"),
            }
        }

        tokio::time::sleep(delay).await;
    }
}
