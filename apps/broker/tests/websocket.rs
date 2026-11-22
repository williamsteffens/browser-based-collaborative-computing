//! A real provider transport talking to a real broker over WebSocket.

use broker::{
    server,
    services::{job, providers},
    state::AppState,
};
use protocol::{
    Capabilities, JobRequest, JobResult, JobStatus, WorkResult,
    WorkerRegistration, WorkerStatus, Workload,
};
use std::net::SocketAddr;
use transport::TransportKind;
use uuid::Uuid;

/// Starts a broker on a free port.
async fn start(state: AppState) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = server::router_for_transport(state, TransportKind::WebSocket);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    address
}

#[tokio::test]
async fn provider_completes_a_job_over_websocket() {
    let state = AppState::default();
    let address = start(state.clone()).await;
    let broker = transport::connect(
        TransportKind::WebSocket,
        &format!("http://{address}"),
    )
    .unwrap();
    let worker_id = Uuid::new_v4();

    // Register. The queue is empty.
    broker
        .register(&WorkerRegistration {
            worker_id,
            hostname: "test".into(),
            capabilities: Capabilities::default(),
        })
        .await
        .unwrap();
    assert!(broker.claim(worker_id).await.unwrap().is_none());

    // Queue a job and claim it.
    let submitted = job::submit(
        &state,
        JobRequest {
            execution: protocol::Execution::Builtin {
                workload: Workload::VectorAdd,
                parameters: serde_json::json!({"a": [1], "b": [2]}),
            },
            limits: protocol::ExecutionLimits::default(),
        },
    )
    .await
    .unwrap();
    let work = broker.claim(worker_id).await.unwrap().expect("assignment");
    assert_eq!(work.job_id, submitted.id);

    // Heartbeat and hand in the result.
    broker.heartbeat(worker_id).await.unwrap();
    broker
        .submit(&WorkResult {
            worker_id,
            work_id: work.id,
            output: JobResult {
                job_id: work.job_id,
                outcome: protocol::Outcome::Value {
                    value: serde_json::json!({"values": [3.0]}),
                },
                computation_seconds: Some(0.001),
            },
        })
        .await
        .unwrap();
    assert!(matches!(
        job::get(&state, submitted.id).await,
        Some(JobStatus::Completed(_))
    ));

    // A connection cannot switch to another worker id.
    let error = broker.heartbeat(Uuid::new_v4()).await.unwrap_err();
    assert!(error.to_string().contains("403"), "{error}");

    // Errors keep their status code.
    let other = transport::connect(
        TransportKind::WebSocket,
        &format!("http://{address}"),
    )
    .unwrap();
    let error = other.heartbeat(Uuid::new_v4()).await.unwrap_err();
    assert!(error.is_not_found(), "{error}");

    // Closing the socket marks the provider Offline.
    drop(broker);
    for _ in 0..50 {
        let offline = providers::list(&state).await.iter().any(|provider| {
            provider.worker_id == worker_id
                && provider.status == WorkerStatus::Offline
        });
        if offline {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("provider was not marked offline after disconnecting");
}
