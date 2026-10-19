//! Execution backend identifiers.

pub enum Backend {
    NativeCpu,
    NativeGpu,
    TS,
    WasmCpu,
    WasmGpu,
    WebGpu,
    WebGL,
}
