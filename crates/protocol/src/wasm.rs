//! WASM module metadata.

use serde::{Deserialize, Serialize};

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
