export interface WorkUnit {
    id: string;
    job_id: string;
    module_hash?: string;
    rpc?: { function: string; arguments: number[] };
}

export interface WorkResult {
    worker_id: string;
    work_id: string;
    job_id: string;
    success: boolean;
    result: number | null | { error: string };
}
