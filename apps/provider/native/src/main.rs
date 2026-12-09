mod cli;
mod compute;
mod module_cache;
mod wasi_engine;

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
            supports_builtins: true,
            wasi_versions: vec![
                protocol::WasiVersion::Preview1,
                protocol::WasiVersion::Preview2,
            ],
            limits: protocol::ExecutionLimits::default(),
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

    let mut modules =
        module_cache::ModuleCache::new(if cli.module_cache { 16 } else { 0 });

    // Retain completed output across submission failures to avoid recomputing.
    let mut pending = None;

    loop {
        if let Some(result) = &pending {
            match broker.submit(result).await {
                Ok(()) => {
                    println!("result submitted");
                    pending = None;
                    continue;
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
                    let mut computation_seconds = None;
                    let mut phase_timings = protocol::PhaseTimings::default();
                    let execution = compute::execute(
                        runtime.as_ref(),
                        broker.as_ref(),
                        &work,
                        registration.worker_id,
                        &mut modules,
                        &mut computation_seconds,
                        &mut phase_timings,
                    );
                    let outcome = {
                        tokio::pin!(execution);
                        let mut heartbeat =
                            tokio::time::interval(Duration::from_secs(5));
                        loop {
                            tokio::select! {
                                result = &mut execution => {
                                    break result.unwrap_or_else(|error| {
                                        protocol::Outcome::HostError {
                                            message: format!("{error:#}"),
                                            retryable: error.downcast_ref::<
                                                transport::TransportError,
                                            >().is_some_and(|error| error.is_retryable()),
                                        }
                                    });
                                }
                                _ = heartbeat.tick() => {
                                    if let Err(error) = broker.heartbeat(
                                        registration.worker_id,
                                    ).await {
                                        eprintln!("heartbeat failed: {error}");
                                    }
                                }
                            }
                        }
                    };

                    pending = Some(WorkResult {
                        worker_id: registration.worker_id,
                        work_id: work.id,
                        output: JobResult {
                            job_id: work.job_id,
                            outcome,
                            computation_seconds,
                            phase_timings: Some(phase_timings),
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
