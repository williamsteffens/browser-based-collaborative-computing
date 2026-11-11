export interface WorkUnit {
    id: string;
    job_id: string;
    module_hash?: string;
    rpc?: { function: string; arguments: number[] };
    input_blob?: string;
}

export interface WorkResult {
    worker_id: string;
    work_id: string;
    job_id: string;
    success: boolean;
    result: number | null | { error: string };
    output_blob?: string;
}
