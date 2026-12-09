use crate::module_cache::ModuleCache;
use anyhow::Context;
use protocol::{Execution, Outcome, PhaseTimings, WorkUnit};
use runtime::ComputeRuntime;
use std::time::Instant;
use transport::ProviderTransport;
use uuid::Uuid;

pub async fn execute(
    runtime: &dyn ComputeRuntime,
    broker: &dyn ProviderTransport,
    work: &WorkUnit,
    worker_id: Uuid,
    modules: &mut ModuleCache,
    computation_seconds: &mut Option<f64>,
    phase_timings: &mut PhaseTimings,
) -> anyhow::Result<Outcome> {
    *computation_seconds = None;
    match &work.execution {
        Execution::Builtin {
            workload,
            parameters,
        } => {
            let parameters = parameters.clone();
            let started = Instant::now();
            let result = runtime.execute(*workload, parameters).await;
            *computation_seconds = Some(started.elapsed().as_secs_f64());
            let value = result.context("builtin execution failed")?;
            Ok(Outcome::Value { value })
        }
        Execution::WasiCommand {
            module_hash,
            args,
            stdin,
            wasi_version,
        } => {
            let download_started = Instant::now();
            let bytes = modules
                .get_or_fetch(module_hash, async || {
                    broker.fetch_module(module_hash).await
                })
                .await?;
            let input = match stdin {
                Some(blob) => broker.fetch_blob(blob).await?,
                None => Vec::new(),
            };
            phase_timings.download_seconds =
                download_started.elapsed().as_secs_f64();
            let args = args.clone();
            let limits = work.limits.clone();
            let wasi_version = *wasi_version;
            let dispatched = Instant::now();
            let (startup, output) = tokio::task::spawn_blocking(move || {
                let startup = dispatched.elapsed().as_secs_f64();
                let output = crate::wasi_engine::run_version(
                    &bytes,
                    &args,
                    input,
                    &limits,
                    wasi_version,
                )?;
                Ok::<_, anyhow::Error>((startup, output))
            })
            .await??;
            *computation_seconds = output.computation_seconds;
            phase_timings.startup_seconds = startup;
            phase_timings.setup_seconds = output.setup_seconds;
            if let Some(failure) = output.failure {
                return Ok(failure);
            }
            let upload_started = Instant::now();
            let stdout = broker
                .upload_output(worker_id, work.id, "stdout", output.stdout)
                .await?;
            let stderr = broker
                .upload_output(worker_id, work.id, "stderr", output.stderr)
                .await?;
            phase_timings.output_upload_seconds =
                upload_started.elapsed().as_secs_f64();
            Ok(Outcome::Exited {
                exit_code: output.exit_code,
                stdout,
                stderr,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::Workload;
    use runtime::{RuntimeKind, create_runtime};
    use serde_json::{Value, json};

    fn broker() -> Box<dyn ProviderTransport> {
        transport::connect(
            transport::TransportKind::HttpPolling,
            "http://127.0.0.1:42069",
        )
        .unwrap()
    }

    fn assignment(parameters: Value) -> WorkUnit {
        WorkUnit {
            id: Uuid::new_v4(),
            job_id: Uuid::new_v4(),
            execution: Execution::Builtin {
                workload: Workload::VectorAdd,
                parameters,
            },
            limits: protocol::ExecutionLimits::default(),
            assigned_worker: None,
            lease_expires_at: None,
            attempts: 0,
        }
    }

    #[tokio::test]
    async fn selected_cpu_runtime_executes_an_assignment() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let work = assignment(json!({"a": [1, -2, 0.5], "b": [4, 2, 1.25]}));
        let outcome = execute(
            runtime.as_ref(),
            broker().as_ref(),
            &work,
            Uuid::new_v4(),
            &mut ModuleCache::new(0),
            &mut None,
            &mut PhaseTimings::default(),
        )
        .await
        .unwrap();
        assert!(matches!(outcome, Outcome::Value { value }
            if value == json!({"values": [5.0, 0.0, 1.75]})));
    }

    #[tokio::test]
    async fn runtime_errors_are_returned_for_invalid_parameters() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let work = assignment(json!({"a": [1], "b": []}));
        let error = execute(
            runtime.as_ref(),
            broker().as_ref(),
            &work,
            Uuid::new_v4(),
            &mut ModuleCache::new(0),
            &mut None,
            &mut PhaseTimings::default(),
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains("equal length"));
    }

    #[test]
    fn rejects_incomplete_assignments() {
        assert!(
            serde_json::from_value::<WorkUnit>(json!({
                "id": Uuid::new_v4(), "job_id": Uuid::new_v4(),
            }))
            .is_err()
        );
    }
}
