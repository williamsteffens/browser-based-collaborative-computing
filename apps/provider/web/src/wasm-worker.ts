import { execute_command, ResourceLimit } from "./wasi-command";
import type { Outcome, PhaseTimings, WorkUnit } from "./protocol";

self.onmessage = async (event: MessageEvent<{
    work: WorkUnit; worker_id: string;
}>) => {
    let outcome: Outcome;
    let computation_seconds: number | null = null;
    const phase_timings: PhaseTimings = {
        startup_seconds: 0,
        download_seconds: 0,
        setup_seconds: 0, 
        output_upload_seconds: 0,
    };
    const record_time = (seconds: number) => {
        computation_seconds = seconds;
    };
    try {
        const { work, worker_id } = event.data;
        outcome = await execute_command(
            work, worker_id, record_time, phase_timings,
        );
    } catch (error) {
        outcome = error instanceof ResourceLimit
            ? { kind: "resource_limit", message: String(error) }
            : { kind: "trapped", message: String(error) };
    }
    self.postMessage({ outcome, computation_seconds, phase_timings });
};

self.postMessage({ kind: "ready" });
