use anyhow::Context;
use std::time::Instant;
use protocol::{Execution, Outcome, WorkUnit};
use runtime::ComputeRuntime;
use transport::ProviderTransport;
use uuid::Uuid;
use crate::wasm_engine::WasmEngine;

pub async fn execute(
    runtime: &dyn ComputeRuntime,
    broker: &dyn ProviderTransport,
    wasm_engine: &mut WasmEngine,
    work: &WorkUnit,
    worker_id: Uuid,
    computation_seconds: &mut Option<f64>,
) -> anyhow::Result<Outcome> {
    *computation_seconds = None;
    match &work.execution {
        Execution::NumericRpc { module_hash, rpc } => {
            if !wasm_engine.contains(module_hash) {
                let bytes = broker.fetch_module(module_hash).await?;
                wasm_engine.compile_and_cache(module_hash, &bytes)?;
            }
            let result = wasm_engine.call(module_hash, rpc);
            *computation_seconds = wasm_engine.computation_seconds;
            Ok(Outcome::Value { value: result? })
        }
        Execution::Builtin { workload, parameters } => {
            let parameters = parameters.clone();
            let started = Instant::now();
            let result = runtime.execute(*workload, parameters).await;
            *computation_seconds = Some(started.elapsed().as_secs_f64());
            let value = result.context("builtin execution failed")?;
            Ok(Outcome::Value { value })
        }
        Execution::WasiCommand { module_hash, args, stdin, .. } => {
            let bytes = broker.fetch_module(module_hash).await?;
            let input = match stdin {
                Some(blob) => broker.fetch_blob(blob).await?,
                None => Vec::new(),
            };
            let args = args.clone();
            let limits = work.limits.clone();
            let output = tokio::task::spawn_blocking(move || {
                crate::wasi_engine::run(&bytes, &args, input, &limits)
            }).await??;
            *computation_seconds = output.computation_seconds;
            if let Some(failure) = output.failure {
                return Ok(failure);
            }
            let stdout = broker.upload_output(
                worker_id, work.id, "stdout", output.stdout,
            ).await?;
            let stderr = broker.upload_output(
                worker_id, work.id, "stderr", output.stderr,
            ).await?;
            Ok(Outcome::Exited { exit_code: output.exit_code, stdout, stderr })
        }
    }
}
