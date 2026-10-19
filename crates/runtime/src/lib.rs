//! CPU and GPU implementations of built-in compute workloads.

use anyhow::Context;
use clap::ValueEnum;

mod cpu;
mod error;
mod gpu;
mod runtime;

pub use cpu::CpuRuntime;
pub use error::ComputeRuntimeError;
pub use gpu::GpuRuntime;
pub use runtime::ComputeRuntime;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RuntimeKind {
    Cpu,
    Gpu,
}

pub fn create_runtime(
    kind: RuntimeKind,
) -> anyhow::Result<Box<dyn ComputeRuntime>> {
    match kind {
        RuntimeKind::Cpu => Ok(Box::new(
            CpuRuntime::new().context("failed to initialize CPU runtime")?,
        )),
        RuntimeKind::Gpu => Ok(Box::new(
            GpuRuntime::new().context("failed to initialize GPU runtime")?,
        )),
    }
}
