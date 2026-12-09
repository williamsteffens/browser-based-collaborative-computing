use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use broker::{
    server::{self, Compression},
    state::AppState,
};
use tower::ServiceExt;
use transport::TransportKind;

const PAYLOAD_SIZE: usize = 64 * 1024;

/// Uploads a highly compressible blob and downloads it with gzip accepted.
/// Returns the download headers, the bytes sent for the upload reply and
/// the download, and the /traffic report afterwards.
async fn round_trip(
    compression: Compression,
) -> (axum::http::HeaderMap, usize, usize, serde_json::Value) {
    let app = server::router_with(
        AppState::default(),
        TransportKind::HttpPolling,
        compression,
    );
    let upload = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/blobs")
                .body(Body::from(vec![0u8; PAYLOAD_SIZE]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upload.status(), StatusCode::CREATED);
    let reply = to_bytes(upload.into_body(), 1024).await.unwrap();
    let blob: serde_json::Value = serde_json::from_slice(&reply).unwrap();

    let download = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/blobs/{}", blob["blob_id"].as_str().unwrap()))
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(download.status(), StatusCode::OK);
    let headers = download.headers().clone();
    let length = to_bytes(download.into_body(), PAYLOAD_SIZE * 2)
        .await
        .unwrap()
        .len();

    let report = app
        .oneshot(
            Request::builder()
                .uri("/traffic")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let report = serde_json::from_slice(
        &to_bytes(report.into_body(), 4096).await.unwrap(),
    )
    .unwrap();
    (headers, reply.len(), length, report)
}

#[tokio::test]
async fn blobs_are_sent_uncompressed_by_default() {
    let (headers, reply, length, report) = round_trip(Compression::None).await;
    assert!(headers.get(header::CONTENT_ENCODING).is_none());
    assert_eq!(length, PAYLOAD_SIZE);
    assert_eq!(report["blob"]["received_bytes"], PAYLOAD_SIZE as u64);
    assert_eq!(report["blob"]["sent_bytes"], (reply + length) as u64);
    assert_eq!(report["module"]["sent_bytes"], 0);
}

#[tokio::test]
async fn gzip_compresses_blob_downloads_and_traffic_counts_wire_bytes() {
    let (headers, reply, length, report) = round_trip(Compression::Gzip).await;
    assert_eq!(headers[header::CONTENT_ENCODING], "gzip");
    assert!(length < PAYLOAD_SIZE / 10, "zeros should compress well");
    assert_eq!(report["blob"]["received_bytes"], PAYLOAD_SIZE as u64);
    assert_eq!(report["blob"]["sent_bytes"], (reply + length) as u64);
}

#[tokio::test]
async fn gzip_leaves_json_responses_uncompressed() {
    let app = server::router_with(
        AppState::default(),
        TransportKind::HttpPolling,
        Compression::Gzip,
    );
    let response = app
        .oneshot(
            Request::builder()
                .uri("/jobs/status")
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
}
