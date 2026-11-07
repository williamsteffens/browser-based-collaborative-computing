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
            "supports_wasm": false,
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
async fn blobs_upload_as_multipart_and_download_as_bytes() {
    let app = server::router(AppState::default());
    let data: &[u8] = b"\0\xff\x10";
    let form = [
        b"--x\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\n",
        data,
        b"\r\n--x--\r\n",
    ]
    .concat();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/blobs")
                .header("content-type", "multipart/form-data; boundary=x")
                .body(Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    let blob: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(blob["size"], data.len());

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/blobs/{}", blob["id"].as_str().unwrap()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(body.as_ref(), data);

    let response = app
        .oneshot(
            Request::builder()
                .uri(format!("/blobs/{}", uuid::Uuid::new_v4()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn wasm_only_provider_skips_builtins_and_completes_rpc() {
    use serde_json::json;

    let app = server::router(AppState::default());
    let worker_id = uuid::Uuid::new_v4();
    let response = post_json(
        app.clone(),
        "/providers/register",
        json!({
            "worker_id": worker_id,
            "hostname": "browser",
            "supports_wasm": true,
            "supports_builtins": false,
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = post_json(
        app.clone(),
        "/jobs",
        json!({
            "workload": "vector_add",
            "parameters": {"a": [1], "b": [2]},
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
            "rpc": {"function": "add", "arguments": [2, 3]},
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
    assert_eq!(work["module_hash"], module["hash"]);
    let response = post_json(
        app.clone(),
        "/results",
        json!({
            "worker_id": worker_id,
            "work_id": work["id"],
            "job_id": work["job_id"],
            "success": true,
            "result": 5,
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}
