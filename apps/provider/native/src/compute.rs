use crate::wasm_engine::WasmEngine;
use anyhow::Context;
use protocol::{Execution, Outcome, WorkUnit};
use runtime::ComputeRuntime;
use std::time::Instant;
use transport::ProviderTransport;
use uuid::Uuid;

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
            let bytes = broker.fetch_module(module_hash).await?;
            let input = match stdin {
                Some(blob) => broker.fetch_blob(blob).await?,
                None => Vec::new(),
            };
            let args = args.clone();
            let limits = work.limits.clone();
            let wasi_version = *wasi_version;
            let output = tokio::task::spawn_blocking(move || {
                crate::wasi_engine::run_version(
                    &bytes,
                    &args,
                    input,
                    &limits,
                    wasi_version,
                )
            })
            .await??;
            *computation_seconds = output.computation_seconds;
            if let Some(failure) = output.failure {
                return Ok(failure);
            }
            let stdout = broker
                .upload_output(worker_id, work.id, "stdout", output.stdout)
                .await?;
            let stderr = broker
                .upload_output(worker_id, work.id, "stderr", output.stderr)
                .await?;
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
    use std::time::Duration;
    use uuid::Uuid;

    fn wasm() -> WasmEngine {
        WasmEngine::new(Duration::from_secs(1)).unwrap()
    }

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
            &mut wasm(),
            &work,
            Uuid::new_v4(),
            &mut None,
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
            &mut wasm(),
            &work,
            Uuid::new_v4(),
            &mut None,
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains("equal length"));
    }

    #[tokio::test]
    async fn executes_cached_module_rpc_without_downloading() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let mut engine = wasm();
        let bytes = wat::parse_str(
            r#"(module
            (func (export "add") (param i32 i32) (result i32)
                local.get 0 local.get 1 i32.add))"#,
        )
        .unwrap();
        engine.compile_and_cache("add", &bytes).unwrap();
        let mut work = assignment(json!({}));
        work.execution = Execution::NumericRpc {
            module_hash: "add".into(),
            rpc: protocol::RpcCall {
                function: "add".into(),
                arguments: vec![2.into(), 3.into()],
            },
        };
        let mut seconds = None;
        let outcome = execute(
            runtime.as_ref(),
            broker().as_ref(),
            &mut engine,
            &work,
            Uuid::new_v4(),
            &mut seconds,
        )
        .await
        .unwrap();
        assert!(
            matches!(outcome, Outcome::Value { value } if value == json!(5))
        );
        assert!(seconds.unwrap() >= 0.0);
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
