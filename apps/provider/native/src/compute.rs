use anyhow::Context;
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
) -> anyhow::Result<Outcome> {
    match &work.execution {
        Execution::NumericRpc { module_hash, rpc } => {
            if !wasm_engine.contains(module_hash) {
                let bytes = broker.fetch_module(module_hash).await?;
                wasm_engine.compile_and_cache(module_hash, &bytes)?;
            }
            Ok(Outcome::Value { value: wasm_engine.call(module_hash, rpc)? })
        }
        Execution::Builtin { workload, parameters } => {
            let value = runtime.execute(*workload, parameters.clone())
                .await.context("builtin execution failed")?;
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
