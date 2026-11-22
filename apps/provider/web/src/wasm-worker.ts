import { execute_command, ResourceLimit } from "./wasi-command";
import type { Outcome, WorkUnit } from "./protocol";

self.onmessage = async (event: MessageEvent<{
    work: WorkUnit; worker_id: string;
}>) => {
    let outcome: Outcome;
    let computation_seconds: number | null = null;
    const record_time = (seconds: number) => {
        computation_seconds = seconds;
    };
    try {
        const { work, worker_id } = event.data;
        outcome = await execute_command(work, worker_id, record_time);
    } catch (error) {
        outcome = error instanceof ResourceLimit
            ? { kind: "resource_limit", message: String(error) }
            : { kind: "trapped", message: String(error) };
    }
    self.postMessage({ outcome, computation_seconds });
};
