import { execute_command, ResourceLimit } from "./wasi-command";
import { bound_memory } from "./wasm-memory";
import type { Outcome, WorkUnit } from "./protocol";

const modules = new Map<string, WebAssembly.Module>();

async function execute(
    work: WorkUnit, record_time: (seconds: number) => void,
): Promise<number | null> {
    if (work.execution.kind !== "numeric_rpc") {
        throw new Error("Expected a WASM module and numeric RPC call");
    }
    const { module_hash, rpc } = work.execution;
    const key = `${module_hash}:${work.limits.memory_bytes}`;
    let module = modules.get(key);
    if (!module) {
        const response = await fetch(
            `/modules/${encodeURIComponent(module_hash)}`,
            { signal: AbortSignal.timeout(10_000) },
        );
        if (!response.ok) {
            throw new Error(`Module download failed: ${response.status}`);
        }
        const bytes = new Uint8Array(await response.arrayBuffer());
        const bounded = bound_memory(bytes, work.limits.memory_bytes, {
            memories: 0,
        });
        module = await WebAssembly.compile(bounded.slice().buffer);
        // Bound the compiled module cache for long-lived provider tabs.
        if (modules.size >= 16) {
            modules.delete(modules.keys().next().value!);
        }
        modules.set(key, module);
    }
    // Fresh instances isolate mutable WASM memory between assignments.
    const instance = await WebAssembly.instantiate(module, {});
    const fn = instance.exports[rpc.function];
    if (typeof fn !== "function") {
        throw new Error(`Missing function export: ${rpc.function}`);
    }
    let value: unknown;
    const started = performance.now();
    try {
        value = fn(...rpc.arguments);
    } finally {
        record_time((performance.now() - started) / 1000);
    }
    if (value === undefined) return null;
    if (typeof value !== "number" || !Number.isFinite(value)) {
        throw new Error("RPC must return a finite number or no value");
    }
    return value;
}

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
        outcome = work.execution.kind === "wasi_command"
            ? await execute_command(work, worker_id, record_time)
            : { kind: "value", value: await execute(work, record_time) };
    } catch (error) {
        outcome = error instanceof ResourceLimit
            ? { kind: "resource_limit", message: String(error) }
            : { kind: "trapped", message: String(error) };
    }
    self.postMessage({ outcome, computation_seconds });
};
