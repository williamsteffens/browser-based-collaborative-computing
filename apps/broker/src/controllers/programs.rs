//! Named uploads and synchronous execution over the existing job pipeline.

use super::routes::service_error;
use crate::{
    services::{blobs, job, modules, programs},
    state::AppState,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use protocol::{JobRequest, JobStatus, Outcome};
use std::time::Duration;

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/programs/{name}",
        post(upload)
            .layer(DefaultBodyLimit::max(modules::MAX_MODULE_SIZE))
            .get(run)
            .head(|| async { StatusCode::METHOD_NOT_ALLOWED }),
    )
}

async fn upload(
    State(state): State<AppState>,
    Path(name): Path<String>,
    bytes: Bytes,
) -> Response {
    match programs::upload(&state, &name, &bytes).await {
        Ok(program) => (
            StatusCode::CREATED,
            [(header::LOCATION, program.location.clone())],
            Json(program),
        )
            .into_response(),
        Err(error) => service_error(error).into_response(),
    }
}

fn arguments(headers: &HeaderMap) -> Result<Vec<String>, &'static str> {
    if headers.get_all("args").iter().count() > 1 {
        return Err(
            "send one Args header, using a JSON array for multiple args",
        );
    }
    let Some(value) = headers.get("args") else {
        return Ok(Vec::new());
    };
    let value = value.to_str().map_err(|_| "Args must be valid text")?;
    if value.trim().is_empty() {
        Ok(Vec::new())
    } else if value.trim_start().starts_with('[') {
        serde_json::from_str(value)
            .map_err(|_| "Args must be a JSON array of strings")
    } else {
        Ok(vec![value.to_owned()])
    }
}

async fn run(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let args = match arguments(&headers) {
        Ok(args) => args,
        Err(message) => {
            return (StatusCode::BAD_REQUEST, message).into_response();
        }
    };
    if headers.get_all("stdin").iter().count() > 1 {
        return (StatusCode::BAD_REQUEST, "send one Stdin header")
            .into_response();
    }
    let input = match headers.get("stdin").map(|value| value.to_str()) {
        Some(Ok(text)) => Some(text),
        Some(Err(_)) => {
            return (StatusCode::BAD_REQUEST, "Stdin must be valid text")
                .into_response();
        }
        None => None,
    };
    let module_hash = match state.get_program(&name).await {
        Ok(Some(hash)) => hash,
        Ok(None) => {
            return (StatusCode::NOT_FOUND, "unknown program").into_response();
        }
        Err(error) => {
            tracing::error!(%error, "failed to look up program");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let stdin = match input {
        Some(text) => match blobs::store(&state, text.as_bytes()).await {
            Ok(blob) => Some(blob),
            Err(error) => return service_error(error).into_response(),
        },
        None => None,
    };
    let submitted = match job::submit(
        &state,
        JobRequest {
            module_hash,
            args,
            stdin,
            limits: Default::default(),
        },
    )
    .await
    {
        Ok(job) => job,
        Err(error) => return service_error(error).into_response(),
    };
    let finished = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match job::get(&state, submitted.id).await {
                Some(
                    JobStatus::Completed(result) | JobStatus::Failed(result),
                ) => {
                    return result;
                }
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    })
    .await;
    let mut response = match finished {
        Err(_) => (StatusCode::ACCEPTED, Json(&submitted)).into_response(),
        Ok(result) => match &result.outcome {
            Outcome::Exited {
                exit_code,
                stdout,
                stderr,
            } => match state.get_blob(&stdout.blob_id).await {
                Ok(Some(bytes)) => {
                    let status = if *exit_code == 0 {
                        StatusCode::OK
                    } else {
                        StatusCode::UNPROCESSABLE_ENTITY
                    };
                    (
                        status,
                        [
                            (
                                header::CONTENT_TYPE.as_str(),
                                "application/octet-stream".to_owned(),
                            ),
                            ("exit-code", exit_code.to_string()),
                            (
                                "stderr-location",
                                format!("/blobs/{}", stderr.blob_id),
                            ),
                        ],
                        bytes.to_vec(),
                    )
                        .into_response()
                }
                other => {
                    tracing::error!(?other, "program stdout unavailable");
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                }
            },
            _ => {
                (StatusCode::UNPROCESSABLE_ENTITY, Json(result)).into_response()
            }
        },
    };
    let headers = response.headers_mut();
    headers.insert(
        header::LOCATION,
        format!("/jobs/{}", submitted.id).parse().unwrap(),
    );
    headers.insert("job-id", submitted.id.to_string().parse().unwrap());
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_support_literal_strings_and_json_arrays() {
        let mut headers = HeaderMap::new();
        assert!(arguments(&headers).unwrap().is_empty());
        headers.insert("args", "will smith".parse().unwrap());
        assert_eq!(arguments(&headers).unwrap(), ["will smith"]);
        headers.insert("args", r#"["will", "smith jones"]"#.parse().unwrap());
        assert_eq!(arguments(&headers).unwrap(), ["will", "smith jones"]);
        headers.insert("args", "[1]".parse().unwrap());
        assert!(arguments(&headers).is_err());
        headers.insert("args", "will".parse().unwrap());
        headers.append("args", "smith".parse().unwrap());
        assert!(arguments(&headers).is_err());
    }
}
