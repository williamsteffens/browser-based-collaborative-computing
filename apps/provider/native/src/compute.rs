//! Execute built-in assignments using the selected compute runtime.

use anyhow::{Context, ensure};
use protocol::WorkUnit;
use runtime::ComputeRuntime;
use serde_json::Value;

pub async fn execute(
    runtime: &dyn ComputeRuntime,
    work: &WorkUnit,
) -> anyhow::Result<Value> {
    ensure!(
        work.module_hash.is_none() && work.rpc.is_none(),
        "WASM execution is not supported by the native provider"
    );
    let workload = work
        .workload
        .context("assignment is missing a built-in workload")?;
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
    use uuid::Uuid;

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
            execute(runtime.as_ref(), &work).await.unwrap(),
            json!({"values": [5.0, 0.0, 1.75]})
        );
    }

    #[tokio::test]
    async fn runtime_errors_are_returned_for_invalid_parameters() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let work = assignment(json!({"a": [1], "b": []}));
        let error = execute(runtime.as_ref(), &work).await.unwrap_err();
        assert!(format!("{error:#}").contains("equal length"));
    }

    #[tokio::test]
    async fn rejects_wasm_and_missing_workloads() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let mut work = assignment(json!({}));
        work.workload = None;
        assert!(
            execute(runtime.as_ref(), &work)
                .await
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
        work.module_hash = Some("wasm-hash".into());
        assert!(
            execute(runtime.as_ref(), &work)
                .await
                .unwrap_err()
                .to_string()
                .contains("WASM")
        );
    }
}
