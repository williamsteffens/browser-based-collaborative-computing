use anyhow::{Context, bail};
use protocol::WorkUnit;
use runtime::ComputeRuntime;
use serde_json::Value;
use transport::ProviderTransport;

use crate::wasm_engine::WasmEngine;

pub async fn execute(
    runtime: &dyn ComputeRuntime,
    broker: &dyn ProviderTransport,
    wasm_engine: &mut WasmEngine,
    work: &WorkUnit,
) -> anyhow::Result<Value> {
    match (
        work.workload,
        work.parameters.as_ref(),
        work.module_hash.as_deref(),
        work.rpc.as_ref(),
    ) {
        (None, None, Some(hash), Some(rpc)) => {
            if !wasm_engine.contains(hash) {
                let bytes = broker.fetch_module(hash).await?;
                wasm_engine.compile_and_cache(hash, &bytes)?;
            }

            wasm_engine.call(hash, rpc)
        }

        (Some(workload), Some(parameters), None, None) => runtime
            .execute(workload, parameters.clone())
            .await
            .context("builtin execution failed"),

        _ => bail!("expected workload, or module_hash and rpc"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::Workload;
    use runtime::{RuntimeKind, create_runtime};
    use serde_json::json;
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
            workload: Some(Workload::VectorAdd),
            module_hash: None,
            rpc: None,
            parameters: Some(parameters),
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
            execute(runtime.as_ref(), broker().as_ref(), &mut wasm(), &work)
                .await
                .unwrap(),
            json!({"values": [5.0, 0.0, 1.75]})
        );
    }

    #[tokio::test]
    async fn runtime_errors_are_returned_for_invalid_parameters() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let work = assignment(json!({"a": [1], "b": []}));
        let error =
            execute(runtime.as_ref(), broker().as_ref(), &mut wasm(), &work)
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
        work.workload = None;
        work.parameters = None;
        work.module_hash = Some("add".into());
        work.rpc = Some(protocol::RpcCall {
            function: "add".into(),
            arguments: vec![2.into(), 3.into()],
        });
        assert_eq!(
            execute(runtime.as_ref(), broker().as_ref(), &mut engine, &work)
                .await
                .unwrap(),
            json!(5)
        );
    }

    #[tokio::test]
    async fn rejects_incomplete_assignments() {
        let runtime = create_runtime(RuntimeKind::Cpu).unwrap();
        let mut work = assignment(json!({}));
        work.workload = None;
        assert!(
            execute(runtime.as_ref(), broker().as_ref(), &mut wasm(), &work)
                .await
                .unwrap_err()
                .to_string()
                .contains("expected")
        );
        work.module_hash = Some("wasm-hash".into());
        assert!(
            execute(runtime.as_ref(), broker().as_ref(), &mut wasm(), &work)
                .await
                .unwrap_err()
                .to_string()
                .contains("expected")
        );
    }
}
