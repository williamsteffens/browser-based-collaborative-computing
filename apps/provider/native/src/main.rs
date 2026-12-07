mod cli;
mod compute;
mod wasi;
mod wasm_engine;

use clap::Parser;
use cli::Cli;
use protocol::{JobResult, WorkResult, WorkerRegistration};
use std::time::Duration;
use uuid::Uuid;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let runtime = runtime::create_runtime(cli.runtime)?;
    let mut wasm_engine = wasm_engine::WasmEngine::new(Duration::from_millis(
        cli.wasm_timeout_ms.get(),
    ))?;
    let broker = transport::connect(cli.transport, &cli.broker)?;

    let registration = WorkerRegistration {
        worker_id: Uuid::new_v4(),
        hostname: std::env::var("HOSTNAME").unwrap_or_else(|_| "native".into()),
        capabilities: protocol::Capabilities {
            supports_wasm: true,
            supports_builtins: true,
        },
        resources: Some(protocol::Resources {
            platform: "native".into(),
            cpu_cores: std::thread::available_parallelism()
                .map_or(1, |n| n.get() as u32),
            memory_bytes: Some(sysinfo::System::new_all().total_memory()),
            gpu: None,
        }),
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
                    let (success, result, output_blob) = match compute::execute(
                        runtime.as_ref(),
                        broker.as_ref(),
                        &mut wasm_engine,
                        &work,
                    )
                    .await
                    {
                        Ok((result, output_blob)) => {
                            (true, result, output_blob)
                        }
                        Err(error) => (
                            false,
                            serde_json::json!({"error": format!("{error:#}")}),
                            None,
                        ),
                    };

                    pending = Some(WorkResult {
                        worker_id: registration.worker_id,
                        work_id: work.id,
                        output: JobResult {
                            job_id: work.job_id,
                            success,
                            result,
                            output_blob,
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
