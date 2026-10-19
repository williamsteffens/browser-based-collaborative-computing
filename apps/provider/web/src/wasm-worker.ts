import type { WorkUnit } from "./protocol";

const modules = new Map<string, WebAssembly.Module>();

async function execute(work: WorkUnit): Promise<number | null> {
    if (!work.module_hash || !work.rpc) {
        throw new Error("Expected a WASM module and numeric RPC call");
    }
    let module = modules.get(work.module_hash);
    if (!module) {
        const response = await fetch(
            `/modules/${encodeURIComponent(work.module_hash)}`,
            { signal: AbortSignal.timeout(10_000) },
        );
        if (!response.ok) {
            throw new Error(`Module download failed: ${response.status}`);
        }
        module = await WebAssembly.compile(await response.arrayBuffer());
        // Bound the compiled module cache for long-lived provider tabs.
        if (modules.size >= 16) {
            modules.delete(modules.keys().next().value!);
        }
        modules.set(work.module_hash, module);
    }
    // Fresh instances isolate mutable WASM memory between assignments.
    const instance = await WebAssembly.instantiate(module, {});
    const fn = instance.exports[work.rpc.function];
    if (typeof fn !== "function") {
        throw new Error(`Missing function export: ${work.rpc.function}`);
    }
    const value: unknown = fn(...work.rpc.arguments);
    if (value === undefined) return null;
    if (typeof value !== "number" || !Number.isFinite(value)) {
        throw new Error("RPC must return a finite number or no value");
    }
    return value;
}

self.onmessage = async (event: MessageEvent<WorkUnit>) => {
    try {
        self.postMessage({ success: true, result: await execute(event.data) });
    } catch (error) {
        self.postMessage({
            success: false,
            result: { error: String(error) },
        });
    }
};
