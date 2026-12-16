use std::{hint::black_box, sync::Mutex, thread, time::Duration};

use criterion::{
    BenchmarkId, Criterion, Throughput, criterion_group, criterion_main,
};
use protocol::{Capabilities, WorkUnit, Workload};
use scheduler::Scheduler;
use serde_json::Value;
use uuid::Uuid;

const GRANULARITY_ELEMENTS: usize = 262_144;
const GRANULARITY_CHUNKS: [usize; 10] = [1, 2, 4, 8, 16, 32, 64, 128, 256, 512];
const GRANULARITY_WORKERS: [usize; 2] = [1, 4];

fn vector_add(a: &[f32], b: &[f32], output: &mut [f32]) {
    for ((out, x), y) in output.iter_mut().zip(a).zip(b) {
        *out = x + y;
    }
}

fn bench_vector_add(c: &mut Criterion) {
    let mut group = c.benchmark_group("runtime/vector_add");

    for size in [1_024, 16_384, 262_144, 1_048_576] {
        let a = vec![1.0_f32; size];
        let b = vec![2.0_f32; size];
        let mut output = vec![0.0_f32; size];

        group.throughput(Throughput::Elements(size as u64));

        group.bench_with_input(
            BenchmarkId::from_parameter(size),
            &size,
            |bencher, _| {
                bencher.iter(|| {
                    vector_add(
                        black_box(&a),
                        black_box(&b),
                        black_box(&mut output),
                    );
                });
            },
        );
    }

    group.finish();
}

fn run_split_vector_add(
    a: &[f32],
    b: &[f32],
    chunk_count: usize,
    worker_count: usize,
) -> Vec<f32> {
    assert_eq!(a.len(), b.len());
    assert!(chunk_count > 0);
    assert!(worker_count > 0);

    let scheduler = Mutex::new(Scheduler::default());
    let chunk_size = a.len().div_ceil(chunk_count);
    {
        let mut scheduler = scheduler.lock().expect("scheduler mutex poisoned");
        for start in (0..a.len()).step_by(chunk_size) {
            let end = (start + chunk_size).min(a.len());
            let work = WorkUnit {
                id: Uuid::new_v4(),
                job_id: Uuid::new_v4(),
                module_hash: None,
                workload: Some(Workload::VectorAdd),
                rpc: None,
                parameters: Some(serde_json::json!({
                    "start": start,
                    "a": &a[start..end],
                    "b": &b[start..end],
                })),
                input_blob: None,
                assigned_worker: None,
                lease_expires_at: None,
                attempts: 0,
            };
            scheduler
                .submit_work(work, Vec::new())
                .expect("scheduler rejected benchmark work");
        }
    }

    let chunks = thread::scope(|scope| {
        let workers = (0..worker_count)
            .map(|_| {
                let scheduler = &scheduler;
                let capabilities = Capabilities::default();
                let worker_id = Uuid::new_v4();

                scope.spawn(move || {
                    let mut completed = Vec::new();
                    loop {
                        let work = scheduler
                            .lock()
                            .expect("scheduler mutex poisoned")
                            .assign(worker_id, &capabilities);
                        let Some(work) = work else {
                            break;
                        };

                        let parameters =
                            work.parameters.expect("work has parameters");
                        let start: usize =
                            serde_json::from_value(parameters["start"].clone())
                                .expect("chunk has a start index");
                        let a: Vec<f32> =
                            serde_json::from_value(parameters["a"].clone())
                                .expect("chunk has vector a");
                        let b: Vec<f32> =
                            serde_json::from_value(parameters["b"].clone())
                                .expect("chunk has vector b");
                        let values = a
                            .into_iter()
                            .zip(b)
                            .map(|(x, y)| x + y)
                            .collect::<Vec<_>>();

                        scheduler
                            .lock()
                            .expect("scheduler mutex poisoned")
                            .complete(
                                work.id,
                                worker_id,
                                work.job_id,
                                &Value::Null,
                            )
                            .expect("scheduler rejected benchmark completion");
                        completed.push((start, values));
                    }
                    completed
                })
            })
            .collect::<Vec<_>>();

        workers
            .into_iter()
            .flat_map(|worker| {
                worker.join().expect("benchmark worker thread panicked")
            })
            .collect::<Vec<_>>()
    });

    let mut output = vec![0.0; a.len()];
    for (start, values) in chunks {
        output[start..start + values.len()].copy_from_slice(&values);
    }
    output
}

fn bench_vector_add_granularity(c: &mut Criterion) {
    let a = vec![1.0_f32; GRANULARITY_ELEMENTS];
    let b = vec![2.0_f32; GRANULARITY_ELEMENTS];
    let expected = vec![3.0_f32; GRANULARITY_ELEMENTS];
    let mut group = c.benchmark_group("runtime/vector_add_granularity");
    group.sample_size(10);
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(2));
    group.throughput(Throughput::Elements(GRANULARITY_ELEMENTS as u64));

    for worker_count in GRANULARITY_WORKERS {
        for chunk_count in GRANULARITY_CHUNKS {
            assert_eq!(
                run_split_vector_add(&a, &b, chunk_count, worker_count),
                expected,
                "incorrect result for {chunk_count} chunks and {worker_count} workers"
            );

            group.bench_with_input(
                BenchmarkId::new(
                    format!("workers={worker_count}"),
                    chunk_count,
                ),
                &chunk_count,
                |bencher, &chunk_count| {
                    bencher.iter(|| {
                        black_box(run_split_vector_add(
                            black_box(&a),
                            black_box(&b),
                            chunk_count,
                            worker_count,
                        ));
                    });
                },
            );
        }
    }

    group.finish();
}

criterion_group!(benches, bench_vector_add, bench_vector_add_granularity);
criterion_main!(benches);
