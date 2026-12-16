use std::hint::black_box;

use criterion::{
    BatchSize, BenchmarkId, Criterion, Throughput, criterion_group,
    criterion_main,
};
use protocol::{WorkUnit, WorkerExecutionEstimate, WorkflowDependency};
use scheduler::{Scheduler, WorkflowTask};
use uuid::Uuid;

fn workflow(
    task_count: usize,
    worker_count: usize,
) -> (Vec<WorkflowTask>, Vec<WorkflowDependency>) {
    let workers: Vec<_> = (0..worker_count)
        .map(|index| Uuid::from_u128(index as u128 + 1))
        .collect();
    let tasks = (0..task_count)
        .map(|index| WorkflowTask {
            task_id: format!("task-{index}"),
            work: WorkUnit {
                id: Uuid::from_u128(index as u128 + 1),
                job_id: Uuid::from_u128(index as u128 + 1),
                module_hash: None,
                workload: None,
                rpc: None,
                parameters: None,
                input_blob: None,
                assigned_worker: None,
                lease_expires_at: None,
                attempts: 0,
            },
            estimates: workers
                .iter()
                .enumerate()
                .map(|(worker_index, worker_id)| WorkerExecutionEstimate {
                    worker_id: *worker_id,
                    duration: ((index * 17 + worker_index * 11) % 100 + 1)
                        as u64,
                })
                .collect(),
        })
        .collect();
    let dependencies = (0..task_count)
        .flat_map(|index| {
            let mut parents = Vec::with_capacity(2);
            if index > 0 {
                parents.push(index - 1);
            }
            if index > 3 {
                parents.push(index - 4);
            }
            parents.into_iter().map(move |parent| WorkflowDependency {
                from: format!("task-{parent}"),
                to: format!("task-{index}"),
                communication_cost: 5,
                result_mapping: None,
            })
        })
        .collect();

    (tasks, dependencies)
}

fn bench_scheduler(c: &mut Criterion) {
    let mut group = c.benchmark_group("scheduler/workflow_submission");

    for task_count in [32, 128, 512, 1_024, 4_096, 16_384] {
        let (tasks, dependencies) = workflow(task_count, 4);
        group.throughput(Throughput::Elements(task_count as u64));

        for (strategy, scheduler) in [
            ("heft", Scheduler::default()),
            ("fifo", Scheduler::Fifo(Default::default())),
        ] {
            group.bench_with_input(
                BenchmarkId::new(strategy, task_count),
                &scheduler,
                |bencher, scheduler| {
                    bencher.iter_batched(
                        || {
                            (
                                scheduler.clone(),
                                tasks.clone(),
                                dependencies.clone(),
                            )
                        },
                        |(mut scheduler, tasks, dependencies)| {
                            black_box(
                                scheduler
                                    .submit_workflow(tasks, dependencies)
                                    .expect("generated workflow is valid"),
                            );
                        },
                        BatchSize::SmallInput,
                    );
                },
            );
        }
    }

    group.finish();
}

criterion_group!(benches, bench_scheduler);
criterion_main!(benches);
