import { generate, $init } from "@bytecodealliance/jco-transpile/component";
import { WASIShim } from "@bytecodealliance/preview2-shim/instantiation";
import { createCli, ComponentExit } from "@bytecodealliance/preview2-shim/cli";
import { Exit, WASI_MODULE, Wasi } from "./wasi";
import { bound_memory } from "./wasm-memory";
import { is_command_failure } from "./command-result";
import type { BlobRef, Outcome, PhaseTimings, WorkUnit } from "./protocol";
import { send } from "./http";

export class ResourceLimit extends Error {}

async function download(path: string, limit: number): Promise<Uint8Array> {
    const response = await send(path);
    if (!response.ok) throw new Error(`Download failed: ${response.status}`);
    const reader = response.body!.getReader();
    const chunks: Uint8Array[] = [];
    let length = 0;
    try {
        while (true) {
            const { done, value } = await reader.read();
            if (done) break;
            length += value.length;
            if (length > limit) throw new ResourceLimit("Download limit");
            chunks.push(value);
        }
    } finally {
        await reader.cancel();
    }
    const bytes = new Uint8Array(length);
    let offset = 0;
    for (const chunk of chunks) {
        bytes.set(chunk, offset);
        offset += chunk.length;
    }
    return bytes;
}

export async function execute_command(
    work: WorkUnit, worker_id: string,
    record_time: (seconds: number) => void,
    timings: PhaseTimings,
    cached_module?: Uint8Array,
    downloaded_module?: (bytes: Uint8Array) => void,
): Promise<Outcome> {
    const execution = work.execution;
    if (execution.kind !== "wasi_command") throw new Error("Expected command");
    const download_started = performance.now();
    let bytes = cached_module;
    if (!bytes) {
        bytes = await download(
            `/modules/${encodeURIComponent(execution.module_hash)}`,
            16 * 1024 ** 2,
        );
        downloaded_module?.(bytes);
    }
    const input = execution.stdin ? await download(
        `/blobs/${encodeURIComponent(execution.stdin.blob_id)}`,
        execution.stdin.size,
    ) : new Uint8Array();
    if (execution.stdin && input.length !== execution.stdin.size) {
        throw new Error("Truncated stdin");
    }
    timings.download_seconds = (performance.now() - download_started) / 1000;
    const setup_started = performance.now();
    let input_offset = 0;
    const output = (limit: number) => {
        const chunks: Uint8Array[] = [];
        let size = 0;
        return {
            handler: {
                write(chunk: Uint8Array) {
                    if (size + chunk.length > limit) {
                        throw new ResourceLimit("Output byte limit exceeded");
                    }
                    chunks.push(chunk.slice());
                    size += chunk.length;
                },
            },
            bytes() {
                const bytes = new Uint8Array(size);
                let offset = 0;
                for (const chunk of chunks) {
                    bytes.set(chunk, offset);
                    offset += chunk.length;
                }
                return bytes;
            },
        };
    };
    const stdout = output(work.limits.stdout_bytes);
    const stderr = output(work.limits.stderr_bytes);
    let exit_code = 0;
    if (execution.wasi_version === "preview1") {
        const bounded = bound_memory(bytes, work.limits.memory_bytes, {
            memories: 0,
        });
        const module = await WebAssembly.compile(bounded.slice().buffer);
        if (!WebAssembly.Module.imports(module).every(
            (item) => item.module === WASI_MODULE && item.kind === "function",
        )) throw new Error("Unsupported WASI Preview 1 import");
        const wasi = new Wasi(
            input, execution.args,
            stdout.handler.write, stderr.handler.write,
        );
        const instance = await WebAssembly.instantiate(module, wasi.imports(module));
        const { memory, _start } = instance.exports;
        if (memory instanceof WebAssembly.Memory) wasi.memory = memory;
        if (typeof _start !== "function") throw new Error("Missing _start export");
        const started = performance.now();
        timings.setup_seconds = (started - setup_started) / 1000;
        try {
            _start();
        } catch (error) {
            if (!(error instanceof Exit)) throw error;
            exit_code = error.code;
        } finally {
            record_time((performance.now() - started) / 1000);
        }
    } else {
        const cli = createCli({
            arguments: ["job", ...execution.args], environment: {},
            stdin: {
                blockingRead(length: bigint) {
                    if (input_offset === input.length) throw { tag: "closed" };
                    const count = Math.min(Number(length), input.length - input_offset);
                    const chunk = input.subarray(input_offset, input_offset + count);
                    input_offset += count;
                    return chunk;
                },
            },
            stdout: stdout.handler, stderr: stderr.handler,
            onExit(code: number) { exit_code = code; },
        });
        const shim = new WASIShim({
            cli,
            sandbox: { preopens: {}, env: {}, enableNetwork: false },
        });
        await $init;
        const generated = generate(bytes, {
            name: "command", instantiation: { tag: "async" },
            noNodejsCompat: true, noTypescript: true, base64Cutoff: 0,
        });
        const files = new Map(generated.files);
        const source = files.get("command.js");
        if (!source) throw new Error("Missing generated component bindings");
        const url = URL.createObjectURL(new Blob([source.slice().buffer], {
            type: "text/javascript",
        }));
        try {
            // Only jco-generated glue is evaluated; uploaded bytes remain WASM.
            const loader = await import(/* @vite-ignore */ url);
            const budget = { memories: 0 };
            const command = await loader.instantiate(async (path: string) => {
                const core = files.get(path);
                if (!core) throw new Error(`Missing core module: ${path}`);
                const bounded = bound_memory(core, work.limits.memory_bytes, budget);
                const module = await WebAssembly.compile(bounded.slice().buffer);
                if (WebAssembly.Module.imports(module).some(
                    (item) => item.kind === "memory",
                )) throw new Error("Imported guest memory is unsupported");
                return module;
            }, shim.getImportObject());
            try {
                const entry = Object.entries(command).find(([name]) => (
                    name === "run" || name.startsWith("wasi:cli/run@")
                ))?.[1] as { run(): void } | undefined;
                if (!entry) throw new Error("Missing WASI command entry point");
                const started = performance.now();
                timings.setup_seconds = (started - setup_started) / 1000;
                try {
                    entry.run();
                } finally {
                    record_time((performance.now() - started) / 1000);
                }
            } catch (error) {
                if (error instanceof ComponentExit) {
                    exit_code = error.code;
                } else if (is_command_failure(error)) {
                    exit_code ||= 1;
                } else {
                    throw error;
                }
            }
        } finally {
            URL.revokeObjectURL(url);
        }
    }
    const upload = async (stream: string, bytes: Uint8Array): Promise<BlobRef> => {
        const path = `/providers/${worker_id}/work/${work.id}/outputs/${stream}`;
        const response = await send(path, {
            method: "POST", body: bytes.slice().buffer,
            headers: { "Content-Type": "application/octet-stream" },
        });
        if (!response.ok) throw new Error(`Upload failed: ${response.status}`);
        return response.json();
    };
    const upload_started = performance.now();
    const stdout_ref = await upload("stdout", stdout.bytes());
    const stderr_ref = await upload("stderr", stderr.bytes());
    timings.output_upload_seconds = (performance.now() - upload_started) / 1000;
    return {
        kind: "exited", exit_code,
        stdout: stdout_ref,
        stderr: stderr_ref,
    };
}
