import type { WorkResult, WorkUnit } from "./protocol";
import { Exit, WASI_MODULE, Wasi } from "./wasi";

const modules = new Map<string, WebAssembly.Module>();

async function download(path: string): Promise<ArrayBuffer> {
    const response = await fetch(path, { signal: AbortSignal.timeout(10_000) });
    if (!response.ok) {
        throw new Error(`Download of ${path} failed: ${response.status}`);
    }
    return response.arrayBuffer();
}

async function upload(data: Blob): Promise<string> {
    const body = new FormData();
    body.append("file", data);
    const response = await fetch("/blobs", {
        method: "POST",
        body,
        signal: AbortSignal.timeout(10_000),
    });
    if (!response.ok) {
        throw new Error(`Output upload failed: ${response.status}`);
    }
    const blob: { id: string } = await response.json();
    return blob.id;
}

async function execute(
    work: WorkUnit,
): Promise<Pick<WorkResult, "result" | "output_blob">> {
    if (!work.module_hash || !work.rpc) {
        throw new Error("Expected a WASM module and numeric RPC call");
    }
    let module = modules.get(work.module_hash);
    if (!module) {
        module = await WebAssembly.compile(
            await download(`/modules/${encodeURIComponent(work.module_hash)}`),
        );
        const wasiOnly = WebAssembly.Module.imports(module).every(
            (i) => i.module === WASI_MODULE && i.kind === "function",
        );
        if (!wasiOnly) {
            throw new Error("WASM modules may only import WASI functions");
        }
        // Bound the compiled module cache for long-lived provider tabs.
        if (modules.size >= 16) {
            modules.delete(modules.keys().next().value!);
        }
        modules.set(work.module_hash, module);
    }
    const stdin = work.input_blob
        ? await download(`/blobs/${encodeURIComponent(work.input_blob)}`)
        : new ArrayBuffer(0);
    const wasi = new Wasi(new Uint8Array(stdin));
    // Fresh instances isolate mutable WASM memory between assignments.
    const imports = wasi.imports(module);
    const instance = await WebAssembly.instantiate(module, imports);
    const { memory, _initialize } = instance.exports;
    if (memory instanceof WebAssembly.Memory) wasi.memory = memory;
    // WASI reactors must run their initializer before other exports.
    if (typeof _initialize === "function") _initialize();
    const fn = instance.exports[work.rpc.function];
    if (typeof fn !== "function") {
        throw new Error(`Missing function export: ${work.rpc.function}`);
    }
    let value: unknown;
    try {
        value = fn(...work.rpc.arguments);
    } catch (error) {
        // Exiting with status 0 is a successful call without a result.
        if (!(error instanceof Exit && error.code === 0)) throw error;
    }
    if (
        value !== undefined &&
        (typeof value !== "number" || !Number.isFinite(value))
    ) {
        throw new Error("RPC must return a finite number or no value");
    }
    const stdout = new Blob(wasi.stdout);
    return {
        result: value ?? null,
        output_blob: stdout.size > 0 ? await upload(stdout) : undefined,
    };
}

self.onmessage = async (event: MessageEvent<WorkUnit>) => {
    try {
        self.postMessage({ success: true, ...(await execute(event.data)) });
    } catch (error) {
        self.postMessage({
            success: false,
            result: { error: String(error) },
        });
    }
};
