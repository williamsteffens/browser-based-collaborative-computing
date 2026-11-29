//! Job submission, status, and results.
use crate::{BlobRef, Execution, ExecutionLimits, Outcome};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: Uuid,
    pub execution: Execution,
    pub limits: ExecutionLimits,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRequest {
    pub module_hash: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub stdin: Option<BlobRef>,
    #[serde(default)]
    pub limits: ExecutionLimits,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum JobStatus {
    Queued,
    Running,
    Completed(JobResult),
    Failed(JobResult),
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct JobResult {
    pub job_id: Uuid,
    pub outcome: Outcome,
    /// Provider-measured entry-point elapsed time, excluding initialization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computation_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_timings: Option<PhaseTimings>,
}

/// Disjoint provider phases, measured with local monotonic clocks.
#[derive(Debug, Default, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct PhaseTimings {
    pub startup_seconds: f64,
    pub download_seconds: f64,
    pub setup_seconds: f64,
    pub output_upload_seconds: f64,
}

impl PhaseTimings {
    pub fn valid(&self) -> bool {
        [
            self.startup_seconds,
            self.download_seconds,
            self.setup_seconds,
            self.output_upload_seconds,
        ]
        .iter()
        .all(|seconds| seconds.is_finite() && *seconds >= 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_durations_must_be_finite_and_nonnegative() {
        let mut phases = PhaseTimings::default();
        assert!(phases.valid());
        for invalid in [-1.0, f64::NAN, f64::INFINITY] {
            phases.setup_seconds = invalid;
            assert!(!phases.valid());
        }
    }

    #[test]
    fn legacy_results_remain_valid_without_phase_timings() {
        let result: JobResult = serde_json::from_value(serde_json::json!({
            "job_id": Uuid::new_v4(),
            "outcome": {"kind": "timed_out"},
        }))
        .unwrap();
        assert!(result.phase_timings.is_none());
    }
}
