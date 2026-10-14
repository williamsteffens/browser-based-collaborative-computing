use anyhow::{Context, ensure};
use protocol::{WorkUnit, Workload};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct VectorAdd {
    a: Vec<f64>,
    b: Vec<f64>,
}

pub fn execute(work: &WorkUnit) -> anyhow::Result<Value> {
    ensure!(
        work.module_hash.is_none() && work.rpc.is_none(),
        "WASM execution is not supported"
    );
    ensure!(
        matches!(work.workload, Some(Workload::VectorAdd)),
        "only vector_add is supported"
    );
    vector_add(&work.parameters)
}

fn vector_add(parameters: &Value) -> anyhow::Result<Value> {
    let input: VectorAdd = serde_json::from_value(parameters.clone())
        .context("parameters must contain numeric arrays a and b")?;
    ensure!(
        input.a.len() == input.b.len(),
        "vectors a and b must have equal lengths"
    );
    let mut output = Vec::with_capacity(input.a.len());
    for (a, b) in input.a.iter().zip(&input.b) {
        let sum = a + b;
        ensure!(
            sum.is_finite(),
            "vector addition produced a non-finite value"
        );
        output.push(sum);
    }
    Ok(serde_json::json!({"c": output}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn adds_vectors_including_negative_and_fractional_values() {
        assert_eq!(
            vector_add(&json!({"a": [1, -2, 0.5], "b": [4, 2, 1.25]})).unwrap(),
            json!({"c": [5.0, 0.0, 1.75]})
        );
        assert_eq!(
            vector_add(&json!({"a": [], "b": []})).unwrap(),
            json!({"c": []})
        );
    }

    #[test]
    fn rejects_invalid_vectors_and_overflow() {
        for parameters in [
            json!({"a": [1], "b": []}),
            json!({"a": ["bad"], "b": [2]}),
            json!({"a": [1]}),
            json!({"a": [f64::MAX], "b": [f64::MAX]}),
        ] {
            assert!(vector_add(&parameters).is_err());
        }
    }
}
