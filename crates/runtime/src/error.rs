use protocol::Workload;
use std::fmt;

#[derive(Debug)]
pub enum ComputeRuntimeError {
    InvalidParameters(String),
    UnsupportedWorkload(Workload),
    ExecutionFailed(String),
}

impl fmt::Display for ComputeRuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParameters(message) => {
                write!(f, "invalid parameters: {message}")
            }

            Self::UnsupportedWorkload(workload) => {
                write!(f, "unsupported workload: {workload:?}")
            }

            Self::ExecutionFailed(message) => {
                write!(f, "execution failed: {message}")
            }
        }
    }
}

impl std::error::Error for ComputeRuntimeError {}
