use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use broker::{server, state::AppState};
use tower::ServiceExt;

#[tokio::test]
async fn starter_routes_return_empty_state_and_missing_jobs_return_404() {
    let app = server::router(AppState::default());
    for (path, expected) in [
        ("/health", "ok"),
        ("/jobs/status", "{}"),
        ("/providers/status", "[]"),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(body.as_ref(), expected.as_bytes(), "{path}");
    }
    let response = app
        .oneshot(
            Request::builder()
                .uri(format!("/jobs/{}", uuid::Uuid::new_v4()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

async fn post_json(
    app: axum::Router,
    path: &str,
    body: serde_json::Value,
) -> axum::response::Response {
    app.oneshot(
        Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn heartbeat_for_registered_provider_returns_no_content() {
    let app = server::router(AppState::default());
    let worker_id = uuid::Uuid::new_v4();
    let response = post_json(
        app.clone(),
        "/providers/register",
        serde_json::json!({
            "worker_id": worker_id,
            "hostname": "test-provider",
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/providers/{worker_id}/heartbeat"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn jobs_reject_builtins_and_infer_core_command() {
    use serde_json::json;

    let app = server::router(AppState::default());
    let worker_id = uuid::Uuid::new_v4();
    let response = post_json(
        app.clone(),
        "/providers/register",
        json!({
            "worker_id": worker_id,
            "hostname": "browser",
            "supports_builtins": false,
            "wasi_versions": ["preview1"],
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = post_json(
        app.clone(),
        "/jobs",
        json!({
            "execution": {
                "kind": "builtin", "workload": "vector_add",
                "parameters": {"a": [1], "b": [2]},
            },
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/providers/{worker_id}/work"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let work: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(work.is_null(), "unexpected assignment: {work}");

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/modules")
                .body(Body::from(&b"\0asm\x01\0\0\0"[..]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let module: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let response = post_json(
        app.clone(),
        "/jobs",
        json!({
            "module_hash": module["hash"],
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/providers/{worker_id}/work"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let work: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(work["execution"]["module_hash"], module["hash"]);
    assert_eq!(work["execution"]["wasi_version"], "preview1");

    let job_id = work["job_id"].as_str().unwrap();
    let status = app.clone().oneshot(
        Request::builder().uri(format!("/jobs/{job_id}"))
            .body(Body::empty()).unwrap(),
    ).await.unwrap();
    assert_eq!(status.headers()["x-provider-id"], worker_id.to_string());
    assert_eq!(status.headers()["x-work-id"], work["id"].as_str().unwrap());
    let attempts = app.oneshot(
        Request::builder().uri(format!("/jobs/{job_id}/attempts"))
            .body(Body::empty()).unwrap(),
    ).await.unwrap();
    let attempts = response_json(attempts).await;
    assert_eq!(attempts.as_array().unwrap().len(), 1);
    assert_eq!(attempts[0]["worker_id"], worker_id.to_string());
    assert_eq!(attempts[0]["status"], "running");
}

async fn response_json(
    response: axum::response::Response,
) -> serde_json::Value {
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn wasi_outputs_are_assignment_scoped_and_nonzero_exit_is_terminal() {
    use serde_json::json;
    let app = server::router(AppState::default());
    let worker = uuid::Uuid::new_v4();
    let registered = post_json(app.clone(), "/providers/register", json!({
        "worker_id": worker, "hostname": "wasi", "wasi_versions": ["preview2"],
    })).await;
    assert_eq!(registered.status(), StatusCode::OK);
    let module = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/modules")
                .body(Body::from(&b"\0asm\x0d\0\x01\0"[..]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(module.status(), StatusCode::CREATED);
    let module = response_json(module).await;
    let upload = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/blobs")
                .body(Body::from("10 23\n"))
                .unwrap(),
        )
        .await
        .unwrap();
    let input = response_json(upload).await;
    let job = post_json(
        app.clone(),
        "/jobs",
        json!({
            "module_hash": module["hash"], "stdin": input, "args": [],
            "limits": {"stdout_bytes": 3, "stderr_bytes": 16},
        }),
    )
    .await;
    assert_eq!(job.status(), StatusCode::CREATED);
    let job = response_json(job).await;
    assert_eq!(job["execution"]["wasi_version"], "preview2");
    let claim = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/providers/{worker}/work"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let work = response_json(claim).await;
    let work_id = work["id"].as_str().unwrap();
    for (uploader, stream, data, status, message) in [
        (
            uuid::Uuid::new_v4(),
            "stdout",
            "",
            StatusCode::CONFLICT,
            "unknown or mismatched assignment",
        ),
        (
            worker,
            "unknown",
            "",
            StatusCode::BAD_REQUEST,
            "unknown stream",
        ),
        (
            worker,
            "stdout",
            "four",
            StatusCode::PAYLOAD_TOO_LARGE,
            "output limit",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/providers/{uploader}/work/{work_id}/outputs/{stream}",
                    ))
                    .body(Body::from(data))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(
            to_bytes(response.into_body(), 4096).await.unwrap(),
            message
        );
    }
    let mut blobs = Vec::new();
    for (stream, data) in [("stdout", ""), ("stderr", "bad input\n")] {
        let uploaded = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/providers/{worker}/work/{work_id}/outputs/{stream}"
                    ))
                    .body(Body::from(data))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(uploaded.status(), StatusCode::CREATED);
        blobs.push(response_json(uploaded).await);
    }
    let mut result = json!({
        "worker_id": worker, "work_id": work["id"], "job_id": job["id"],
        "computation_seconds": 0.002,
        "outcome": {"kind": "exited", "exit_code": 1,
            "stdout": blobs[0], "stderr": blobs[1]},
    });
    result["outcome"]["stdout"] = input;
    let invalid = post_json(app.clone(), "/results", result.clone()).await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let mut invalid_timings = result.clone();
    invalid_timings["outcome"]["stdout"] = blobs[0].clone();
    invalid_timings["phase_timings"] = json!({
        "startup_seconds": 0, "download_seconds": 0,
        "setup_seconds": -1, "output_upload_seconds": 0,
    });
    let invalid_phases = post_json(app.clone(), "/results", invalid_timings).await;
    assert_eq!(invalid_phases.status(), StatusCode::BAD_REQUEST);
    result["outcome"]["stdout"] = blobs[0].clone();
    let accepted = post_json(app.clone(), "/results", result.clone()).await;
    assert_eq!(accepted.status(), StatusCode::NO_CONTENT);
    let repeated = post_json(app.clone(), "/results", result).await;
    assert_eq!(repeated.status(), StatusCode::CONFLICT);
    let status = app
        .oneshot(
            Request::builder()
                .uri(format!("/jobs/{}", job["id"].as_str().unwrap()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response_json(status).await;
    assert_eq!(status["Failed"]["outcome"]["exit_code"], 1);
    assert_eq!(status["Failed"]["computation_seconds"], 0.002);
}

#[tokio::test]
async fn jobs_reject_legacy_shapes_and_invalid_limits() {
    use serde_json::json;
    let app = server::router(AppState::default());
    assert_eq!(
        post_json(
            app.clone(),
            "/jobs",
            json!({
                "workload": "vector_add", "parameters": {},
            })
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post_json(
            app,
            "/jobs",
            json!({
                "module_hash": "missing", "limits": {"timeout_ms": 0},
            })
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn scheduling_header_preserves_first_assignment_across_retries() {
    use serde_json::json;

    let state = AppState::default();
    let module = broker::services::modules::store(&state, b"\0asm\x01\0\0\0")
        .await
        .unwrap();
    let app = server::router(state);
    let worker = uuid::Uuid::new_v4();
    let registered = post_json(
        app.clone(),
        "/providers/register",
        json!({
            "worker_id": worker, "hostname": "timing-test",
            "wasi_versions": ["preview1"],
        }),
    )
    .await;
    assert_eq!(registered.status(), StatusCode::OK);
    let submitted = post_json(
        app.clone(),
        "/jobs",
        json!({
            "module_hash": module.hash,
        }),
    )
    .await;
    assert_eq!(submitted.status(), StatusCode::CREATED);
    let job: serde_json::Value = serde_json::from_slice(
        &to_bytes(submitted.into_body(), 4096).await.unwrap(),
    )
    .unwrap();
    let path = format!("/jobs/{}", job["id"].as_str().unwrap());
    let queued = app
        .clone()
        .oneshot(Request::builder().uri(&path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert!(
        queued
            .headers()
            .get("x-scheduling-latency-seconds")
            .is_none()
    );
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let claimed = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/providers/{worker}/work"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let work: serde_json::Value = serde_json::from_slice(
        &to_bytes(claimed.into_body(), 4096).await.unwrap(),
    )
    .unwrap();
    let running = app
        .clone()
        .oneshot(Request::builder().uri(&path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let first = running.headers()["x-scheduling-latency-seconds"].clone();
    assert!(first.to_str().unwrap().parse::<f64>().unwrap() >= 0.01);
    let body = to_bytes(running.into_body(), 4096).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        json!("Running")
    );
    let invalid = post_json(
        app.clone(),
        "/results",
        json!({
            "worker_id": worker, "work_id": work["id"], "job_id": job["id"],
            "computation_seconds": -1,
            "outcome": {"kind": "value", "value": 3},
        }),
    )
    .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let failed = post_json(
        app.clone(),
        "/results",
        json!({
            "worker_id": worker, "work_id": work["id"],
            "job_id": job["id"], "outcome": {
                "kind": "host_error", "message": "retry", "retryable": true,
            },
        }),
    )
    .await;
    assert_eq!(failed.status(), StatusCode::NO_CONTENT);
    let reclaimed = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/providers/{worker}/work"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reclaimed.status(), StatusCode::OK);
    let retried = app
        .oneshot(Request::builder().uri(&path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(retried.headers()["x-scheduling-latency-seconds"], first);
}

#[tokio::test]
async fn preview1_jobs_pass_input_and_output_blobrefs_through() {
    use broker::services::{blobs, modules};
    use serde_json::json;

    let state = AppState::default();
    let module = modules::store(&state, b"\0asm\x01\0\0\0").await.unwrap();
    let input = blobs::store(&state, b"input").await.unwrap();
    let app = server::router(state);
    let job = |stdin: serde_json::Value| {
        json!({
            "module_hash": module.hash, "stdin": stdin, "args": [],
        })
    };
    let missing = json!({"blob_id": "missing", "size": 5});
    assert_eq!(
        post_json(app.clone(), "/jobs", job(missing)).await.status(),
        StatusCode::BAD_REQUEST
    );
    let input = serde_json::to_value(input).unwrap();
    let mut truncated = input.clone();
    truncated["size"] = json!(1);
    assert_eq!(
        post_json(app.clone(), "/jobs", job(truncated))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let submitted = post_json(app.clone(), "/jobs", job(input.clone())).await;
    assert_eq!(submitted.status(), StatusCode::CREATED);
    let worker = uuid::Uuid::new_v4();
    post_json(app.clone(), "/providers/register", json!({
        "worker_id": worker, "hostname": "preview1", "wasi_versions": ["preview1"],
    })).await;
    let claim = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/providers/{worker}/work"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let work = response_json(claim).await;
    assert_eq!(work["execution"]["stdin"], input);
    let mut outputs = Vec::new();
    for (stream, data) in [("stdout", "output"), ("stderr", "")] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/providers/{worker}/work/{}/outputs/{stream}",
                        work["id"].as_str().unwrap()
                    ))
                    .body(Body::from(data))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        outputs.push(response_json(response).await);
    }
    assert_eq!(post_json(app.clone(), "/results", json!({
        "worker_id": worker, "work_id": work["id"], "job_id": work["job_id"],
        "outcome": {"kind": "exited", "exit_code": 0,
            "stdout": outputs[0], "stderr": outputs[1]},
        "computation_seconds": 0.002,
        "phase_timings": {"startup_seconds": 0.001,
            "download_seconds": 0.003, "setup_seconds": 0.004,
            "output_upload_seconds": 0.005},
    })).await.status(), StatusCode::NO_CONTENT);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/jobs/{}", work["job_id"].as_str().unwrap()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response_json(response).await;
    assert_eq!(status["Completed"]["outcome"]["stdout"], outputs[0]);
    assert_eq!(status["Completed"]["phase_timings"]["setup_seconds"], 0.004);
    let response = app
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/blobs/{}",
                    outputs[0]["blob_id"].as_str().unwrap()
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        to_bytes(response.into_body(), 4096).await.unwrap(),
        "output"
    );
}
