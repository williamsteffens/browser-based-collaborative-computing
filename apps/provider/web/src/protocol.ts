export interface BlobRef {
    blob_id: string;
    size: number;
}

export interface ExecutionLimits {
    timeout_ms: number;
    memory_bytes: number;
    stdout_bytes: number;
    stderr_bytes: number;
}

export type Execution = {
    kind: "wasi_command";
    module_hash: string;
    wasi_version: "preview1" | "preview2";
    args: string[];
    stdin: BlobRef | null;
} | {
    kind: "builtin";
    workload: string;
    parameters: unknown;
};

export type Outcome =
    | { kind: "value"; value: unknown }
    | { kind: "exited"; exit_code: number; stdout: BlobRef; stderr: BlobRef }
    | { kind: "timed_out" }
    | { kind: "resource_limit" | "trapped"; message: string }
    | { kind: "host_error"; message: string; retryable: boolean };

export interface WorkUnit {
    id: string;
    job_id: string;
    execution: Execution;
    limits: ExecutionLimits;
}

export interface WorkResult {
    worker_id: string;
    work_id: string;
    job_id: string;
    outcome: Outcome;
    computation_seconds?: number | null;
    phase_timings?: PhaseTimings;
}

export interface PhaseTimings {
    startup_seconds: number;
    download_seconds: number;
    setup_seconds: number;
    output_upload_seconds: number;
}

export function successful(outcome: Outcome): boolean {
    return outcome.kind === "value"
        || (outcome.kind === "exited" && outcome.exit_code === 0);
}
