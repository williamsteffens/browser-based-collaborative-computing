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

#[tokio::test]
async fn heartbeat_for_registered_provider_returns_no_content() {
    let state = AppState::default();
    let worker_id = uuid::Uuid::new_v4();
    let app = server::router(state.clone());
    let registration = serde_json::json!({
        "worker_id": worker_id,
        "hostname": "test-provider",
        "supports_wasm": false
    });
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/providers/register")
                .header("content-type", "application/json")
                .body(Body::from(registration.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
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
