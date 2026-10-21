use anyhow::{Context, ensure};
use protocol::{BytecodeOutput, BytecodeParameters, WorkUnit, Workload};
use runtime::ComputeRuntime;
use serde::Deserialize;
use serde_json::Value;

use crate::bytecode::BytecodeExecutor;

pub async fn execute(
    runtime: &dyn ComputeRuntime,
    bytecode: &mut BytecodeExecutor,
    work: &WorkUnit,
) -> anyhow::Result<Value> {
    ensure!(
        work.module_hash.is_none() && work.rpc.is_none(),
        "WASM RPC calls are not supported by the native provider; use the bytecode workload"
    );
    let workload = work
        .workload
        .context("assignment is missing a built-in workload")?;
    if let Workload::Bytecode = workload {
        let parameters = BytecodeParameters::deserialize(&work.parameters)
            .context("invalid bytecode parameters")?;
        let output = bytecode.execute(&parameters.module, parameters.payload)?;
        return Ok(serde_json::to_value(BytecodeOutput { output })?);
    }
    runtime
        .execute(workload, work.parameters.clone())
        .await
        .context("compute runtime execution failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::Workload;
    use runtime::{RuntimeKind, create_runtime};
    use serde_json::json;
    use std::time::Duration;
    use uuid::Uuid;

    fn bytecode() -> BytecodeExecutor {
        BytecodeExecutor::new(Duration::from_secs(1)).unwrap()
    }

    fn assignment(parameters: Value) -> WorkUnit {
        WorkUnit {
            id: Uuid::new_v4(),
            job_id: Uuid::new_v4(),
            workload: Some(Workload::VectorAdd),
            module_hash: None,
            rpc: None,
            parameters,
            assigned_worker: None,
            lease_expires_at: None,
            attempts: 0,
        }
    }

    #[tokio::test]
    async fn selected_cpu_runtime_executes_an_assignment() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let work = assignment(json!({"a": [1, -2, 0.5], "b": [4, 2, 1.25]}));
        assert_eq!(
            execute(runtime.as_ref(), &mut bytecode(), &work)
                .await
                .unwrap(),
            json!({"values": [5.0, 0.0, 1.75]})
        );
    }

    #[tokio::test]
    async fn runtime_errors_are_returned_for_invalid_parameters() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let work = assignment(json!({"a": [1], "b": []}));
        let error = execute(runtime.as_ref(), &mut bytecode(), &work)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("equal length"));
    }

    #[tokio::test]
    async fn rejects_wasm_and_missing_workloads() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let mut work = assignment(json!({}));
        work.workload = None;
        assert!(
            execute(runtime.as_ref(), &mut bytecode(), &work)
                .await
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
        work.module_hash = Some("wasm-hash".into());
        assert!(
            execute(runtime.as_ref(), &mut bytecode(), &work)
                .await
                .unwrap_err()
                .to_string()
                .contains("WASM")
        );
    }
}
