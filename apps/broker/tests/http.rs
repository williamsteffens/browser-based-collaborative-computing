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
