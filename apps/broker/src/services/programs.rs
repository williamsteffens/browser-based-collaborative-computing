//! Friendly program names referencing content-addressed WASM modules.

use super::{ServiceError, modules};
use crate::state::AppState;
use serde::Serialize;

#[derive(Serialize)]
pub struct Program {
    pub message: &'static str,
    pub name: String,
    pub module_hash: String,
    pub location: String,
}

pub async fn upload(
    state: &AppState,
    name: &str,
    bytes: &[u8],
) -> Result<Program, ServiceError> {
    if name.is_empty()
        || name.len() > 100
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return Err(ServiceError::InvalidRequest(
            "program name must start with a letter or digit and contain \
             only letters, digits, '-', '_', or '.' (maximum 100 bytes)",
        ));
    }
    let module = modules::store(state, bytes).await?;
    let name =
        state
            .store_program(name, &module.hash)
            .await
            .map_err(|error| {
                tracing::error!(%error, "failed to store program name");
                ServiceError::Internal
            })?;
    Ok(Program {
        message: "program created",
        location: format!("/programs/{name}"),
        name,
        module_hash: module.hash,
    })
}
