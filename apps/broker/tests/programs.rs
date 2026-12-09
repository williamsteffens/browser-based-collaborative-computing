use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    response::Response,
};
use broker::{
    server,
    services::{blobs, job, programs, providers, work},
    state::AppState,
};
use protocol::{
    Capabilities, Execution, JobResult, JobStatus, Outcome, WasiVersion,
    WorkResult, WorkerRegistration,
};
use serde_json::{Value, json};
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

const MODULE: &[u8] = b"\0asm\x01\0\0\0";

async fn upload(app: Router, name: &str, bytes: &[u8]) -> Response {
    app.oneshot(
        Request::post(format!("/programs/{name}"))
            .body(Body::from(bytes.to_vec()))
            .unwrap(),
    )
    .await
    .unwrap()
}

async fn json_body(response: Response) -> Value {
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn concurrent_uploads_get_unique_names_and_share_module_storage() {
    let state = AppState::default();
    let app = server::router(state.clone());
    let (first, second, third) = tokio::join!(
        upload(app.clone(), "hello", MODULE),
        upload(app.clone(), "hello", MODULE),
        upload(app.clone(), "hello", MODULE),
    );
    let mut names = Vec::new();
    let mut hashes = Vec::new();
    for response in [first, second, third] {
        assert_eq!(response.status(), StatusCode::CREATED);
        let location = response.headers()["location"].clone();
        let program = json_body(response).await;
        assert_eq!(program["message"], "program created");
        assert_eq!(program["location"], location.to_str().unwrap());
        names.push(program["name"].as_str().unwrap().to_owned());
        hashes.push(program["module_hash"].as_str().unwrap().to_owned());
    }
    names.sort();
    assert_eq!(names, ["hello", "hello-1", "hello-2"]);
    assert!(hashes.iter().all(|hash| hash == &hashes[0]));
    let bytes = app
        .oneshot(
            Request::get(format!("/modules/{}", hashes[0]))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(to_bytes(bytes.into_body(), 4096).await.unwrap(), MODULE);
}

#[tokio::test]
async fn upload_rejects_invalid_names_bytes_and_oversized_modules() {
    let app = server::router(AppState::default());
    for name in [".hidden", "bad%20name", &"a".repeat(101)] {
        assert_eq!(
            upload(app.clone(), name, MODULE).await.status(),
            StatusCode::BAD_REQUEST,
        );
    }
    assert_eq!(
        upload(app.clone(), "hello", b"not WASM").await.status(),
        StatusCode::BAD_REQUEST,
    );
    let oversized = vec![0; broker::services::modules::MAX_MODULE_SIZE + 1];
    assert_eq!(
        upload(app.clone(), "hello", &oversized).await.status(),
        StatusCode::PAYLOAD_TOO_LARGE,
    );
    let valid = upload(app, "hello", MODULE).await;
    assert_eq!(json_body(valid).await["name"], "hello");
}

#[tokio::test]
async fn program_runs_forward_args_stdin_and_return_stdout_and_exit_status() {
    for (args, expected, input, exit_code) in [
        ("will smith", vec!["will smith"], None, 0),
        (
            r#"["will", "smith jones"]"#,
            vec!["will", "smith jones"],
            Some("10 23"),
            7,
        ),
        ("", vec![], Some("800 800 1000"), 0),
        ("", vec![], Some(""), 0),
    ] {
        let state = AppState::default();
        let program = programs::upload(&state, "hello", MODULE).await.unwrap();
        let worker_id = Uuid::new_v4();
        providers::register(
            &state,
            WorkerRegistration {
                worker_id,
                hostname: "test".into(),
                capabilities: Capabilities {
                    wasi_versions: vec![WasiVersion::Preview1],
                    ..Default::default()
                },
                resources: None,
            },
        )
        .await;
        let app = server::router(state.clone());
        let mut request = Request::get("/programs/hello").header("Args", args);
        if let Some(input) = input {
            request = request.header("Stdin", input);
        }
        let request =
            tokio::spawn(app.oneshot(request.body(Body::empty()).unwrap()));
        let assignment = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(work) =
                    work::claim(&state, worker_id).await.unwrap()
                {
                    break work;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        match &assignment.execution {
            Execution::WasiCommand {
                args,
                module_hash,
                wasi_version,
                stdin,
            } => {
                assert_eq!(args, &expected);
                assert_eq!(module_hash, &program.module_hash);
                assert_eq!(*wasi_version, WasiVersion::Preview1);
                if let Some(input) = input {
                    let blob = stdin.as_ref().expect("stdin blob");
                    let bytes = blobs::get(&state, &blob.blob_id)
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(&*bytes, input.as_bytes());
                    assert_eq!(blob.size, input.len() as u64);
                } else {
                    assert!(stdin.is_none());
                }
            }
            _ => panic!("expected WASI command"),
        }
        let stdout = work::upload_output(
            &state,
            worker_id,
            assignment.id,
            "stdout",
            b"hello\0world\n",
        )
        .await
        .unwrap();
        let stderr = work::upload_output(
            &state,
            worker_id,
            assignment.id,
            "stderr",
            b"diagnostic\n",
        )
        .await
        .unwrap();
        work::complete(
            &state,
            WorkResult {
                worker_id,
                work_id: assignment.id,
                output: JobResult {
                    job_id: assignment.job_id,
                    outcome: Outcome::Exited {
                        exit_code,
                        stdout,
                        stderr: stderr.clone(),
                    },
                    computation_seconds: None,
                    phase_timings: None,
                },
            },
        )
        .await
        .unwrap();
        let response = request.await.unwrap().unwrap();
        assert_eq!(
            response.status(),
            if exit_code == 0 {
                StatusCode::OK
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            }
        );
        assert_eq!(response.headers()["exit-code"], exit_code.to_string());
        assert_eq!(response.headers()["job-id"], assignment.job_id.to_string());
        assert_eq!(
            response.headers()["location"],
            format!("/jobs/{}", assignment.job_id)
        );
        assert_eq!(
            response.headers()["stderr-location"],
            format!("/blobs/{}", stderr.blob_id)
        );
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(
            to_bytes(response.into_body(), 4096).await.unwrap(),
            &b"hello\0world\n"[..]
        );
    }
}

#[tokio::test]
async fn unknown_programs_bad_args_and_head_do_not_submit_jobs() {
    let state = AppState::default();
    programs::upload(&state, "hello", MODULE).await.unwrap();
    let app = server::router(state.clone());
    for (request, status) in [
        (Request::get("/programs/missing"), StatusCode::NOT_FOUND),
        (
            Request::head("/programs/hello"),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            Request::get("/programs/hello").header("args", "[1]"),
            StatusCode::BAD_REQUEST,
        ),
        (
            Request::get("/programs/hello").header("args", "a".repeat(32_769)),
            StatusCode::BAD_REQUEST,
        ),
        (
            Request::get("/programs/hello")
                .header("Stdin", "first")
                .header("Stdin", "second"),
            StatusCode::BAD_REQUEST,
        ),
        (
            Request::get("/programs/hello").header(
                "Stdin",
                axum::http::HeaderValue::from_bytes(&[0xff]).unwrap(),
            ),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
    assert!(job::list(&state).await.is_empty());
}

#[tokio::test]
async fn pending_program_returns_job_location_after_wait_limit() {
    let state = AppState::default();
    programs::upload(&state, "hello", MODULE).await.unwrap();
    let response = server::router(state.clone())
        .oneshot(Request::get("/programs/hello").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let location = response.headers()["location"].clone();
    let submitted = json_body(response).await;
    assert_eq!(
        location.to_str().unwrap(),
        format!("/jobs/{}", submitted["id"].as_str().unwrap())
    );
    let id = serde_json::from_value(submitted["id"].clone()).unwrap();
    assert!(matches!(
        job::get(&state, id).await,
        Some(JobStatus::Queued)
    ));
    assert_eq!(job::list(&state).await.len(), 1);
    assert_eq!(submitted["execution"]["args"], json!([]));
}
