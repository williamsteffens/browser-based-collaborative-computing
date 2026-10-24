//! CPU workloads operating on JSON-encoded vectors and matrices.

use async_trait::async_trait;
use serde_json::Value;

use super::{ComputeRuntime, ComputeRuntimeError};
use crate::runtime::extract_parameter_value;

pub struct CpuRuntime;

#[async_trait]
impl ComputeRuntime for CpuRuntime {
    fn new() -> Result<Self, ComputeRuntimeError> {
        Ok(Self)
    }

    async fn vector_add(
        &self,
        parameters: &Value,
    ) -> Result<Value, ComputeRuntimeError> {
        let a: Vec<f32> = extract_parameter_value(parameters, "a")?;
        let b: Vec<f32> = extract_parameter_value(parameters, "b")?;

        if a.len() != b.len() {
            return Err(ComputeRuntimeError::InvalidParameters(
                "vectors must have equal length".into(),
            ));
        }

        let values =
            a.into_iter().zip(b).map(|(a, b)| a + b).collect::<Vec<_>>();

        Ok(serde_json::json!({
            "values": values
        }))
    }

    async fn vector_scale(
        &self,
        parameters: &Value,
    ) -> Result<Value, ComputeRuntimeError> {
        let values: Vec<f32> = extract_parameter_value(parameters, "values")?;
        let scalar: f32 = extract_parameter_value(parameters, "scalar")?;
        let scaled_values =
            values.into_iter().map(|v| v * scalar).collect::<Vec<_>>();

        Ok(serde_json::json!({
            "values": scaled_values
        }))
    }

    async fn matrix_multiply(
        &self,
        parameters: &Value,
    ) -> Result<Value, ComputeRuntimeError> {
        let a: Vec<f32> = extract_parameter_value(parameters, "a")?;
        let b: Vec<f32> = extract_parameter_value(parameters, "b")?;

        let params = parameters.get("params").ok_or_else(|| {
            ComputeRuntimeError::InvalidParameters(
                "missing parameters.params".into(),
            )
        })?;

        let m: usize = extract_parameter_value(params, "m")?;
        let k: usize = extract_parameter_value(params, "k")?;
        let n: usize = extract_parameter_value(params, "n")?;

        if m.checked_mul(k) != Some(a.len())
            || k.checked_mul(n) != Some(b.len())
        {
            return Err(ComputeRuntimeError::InvalidParameters(
                "matrix dimensions do not match input lengths".into(),
            ));
        }

        let mut values = vec![0.0_f32; m * n];

        // Matrices use row-major storage: A is m by k, B is k by n.
        for row in 0..m {
            for col in 0..n {
                for i in 0..k {
                    values[row * n + col] += a[row * k + i] * b[i * n + col];
                }
            }
        }

        Ok(serde_json::json!({
            "values": values
        }))
    }
}
