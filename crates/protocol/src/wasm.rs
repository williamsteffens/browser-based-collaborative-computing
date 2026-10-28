//! WASM module metadata and exported-function calls.

use serde::{Deserialize, Serialize};

/// Calls an exported WASM function using positional numeric arguments.
/// The initial ABI supports i32/f32/f64 arguments and JSON numeric results.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RpcCall {
    pub function: String,
    pub arguments: Vec<serde_json::Number>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmFormat {
    CoreModule,
    Component,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WasmModule {
    pub hash: String,
    pub size: usize,
    pub format: WasmFormat,
}
