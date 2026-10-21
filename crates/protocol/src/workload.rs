//! Built-in computational workloads.

use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Workload {
    VectorAdd,
    VectorScale,
    Saxpy,
    MatrixMultiply,
    Mandelbrot,
    MonteCarlo,
    Bytecode,
}
