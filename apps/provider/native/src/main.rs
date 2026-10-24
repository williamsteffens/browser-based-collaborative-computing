mod cli;
mod compute;

use clap::Parser;
use cli::Cli;
use protocol::{JobResult, WorkResult, WorkerRegistration};
use std::time::Duration;
use uuid::Uuid;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let runtime = runtime::create_runtime(cli.runtime)?;
    let broker = transport::connect(cli.transport, &cli.broker)?;

    let registration = WorkerRegistration {
        worker_id: Uuid::new_v4(),
        hostname: std::env::var("HOSTNAME").unwrap_or_else(|_| "native".into()),
        capabilities: protocol::Capabilities {
            supports_wasm: false,
        },
    };

    let delay = Duration::from_millis(cli.poll_interval_ms.get());

    println!(
        "provider {} connecting to {} via {} with {:?} runtime",
        registration.worker_id, cli.broker, cli.transport, cli.runtime
    );

    // Retry transient failures; configuration errors require user action.
    loop {
        let connection = async {
            broker.verify_broker().await?;
            broker.register(&registration).await
        }
        .await;
        match connection {
            Ok(()) => break,
            Err(error) if error.is_retryable() => {
                eprintln!("registration failed; retrying: {error}")
            }
            Err(error) => return Err(error.into()),
        }
        tokio::time::sleep(delay).await;
    }

    // Retain completed output across submission failures to avoid recomputing.
    let mut pending = None;

    loop {
        if let Some(result) = &pending {
            match broker.submit(result).await {
                Ok(()) => {
                    println!("result submitted");
                    pending = None;
                }

                Err(error) if error.is_conflict() => {
                    eprintln!("assignment no longer active: {error}");
                    pending = None;
                }

                Err(error) => {
                    eprintln!("result submission failed; retrying: {error}")
                }
            }
        } else {
            // Poll for work; an existing assignment is returned on repeated polls.
            match broker.claim(registration.worker_id).await {
                Ok(Some(work)) => {
                    println!("executing job {}", work.job_id);
                    let execution = compute::execute(runtime.as_ref(), &work);
                    tokio::pin!(execution);
                    let mut heartbeat = tokio::time::interval_at(
                        tokio::time::Instant::now() + Duration::from_secs(10),
                        Duration::from_secs(10),
                    );
                    let execution_result = loop {
                        tokio::select! {
                            result = &mut execution => break result,
                            _ = heartbeat.tick() => {
                                // Keep the work lease alive during execution.
                                if let Err(error) = broker.heartbeat(registration.worker_id).await {
                                    eprintln!("worker heartbeat failed: {error}");
                                }
                            }
                        }
                    };
                    let (success, result) = match execution_result {
                        Ok(result) => (true, result),
                        Err(error) => (
                            false,
                            serde_json::json!({"error": format!("{error:#}")}),
                        ),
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

                Err(error) if error.is_not_found() => {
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
