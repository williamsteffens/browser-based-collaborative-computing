import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import ts from "typescript";

async function sourceModule(name) {
    const source = await readFile(
        new URL(`../src/${name}.ts`, import.meta.url),
    );
    const { outputText } = ts.transpileModule(source.toString(), {
        compilerOptions: {
            target: ts.ScriptTarget.ES2022,
            module: ts.ModuleKind.ESNext,
        },
    });
    const encoded = Buffer.from(outputText).toString("base64");
    return import(`data:text/javascript;base64,${encoded}`);
}

const { Wasi, Exit, WASI_MODULE } = await sourceModule("wasi");
const { resolve_worker_id } = await sourceModule("identity");
const { is_command_failure } = await sourceModule("command-result");
const { ModuleCache } = await sourceModule("module-cache");

test("module cache reuses modules, evicts the oldest and can be disabled", () => {
    const cache = new ModuleCache(2);
    const [a, b, c] = [1, 2, 3].map((byte) => new Uint8Array([byte]));
    cache.set("a", a);
    cache.set("b", b);
    assert.equal(cache.get("a"), a);
    cache.set("c", c);
    assert.equal(cache.get("a"), undefined);
    assert.equal(cache.get("b"), b);
    assert.equal(cache.get("c"), c);
    const disabled = new ModuleCache(0);
    disabled.set("a", a);
    assert.equal(disabled.enabled, false);
    assert.equal(disabled.get("a"), undefined);
});

test("Preview 2 unit command errors are exits, while traps remain errors", () => {
    const failure = new Error("undefined (see error.payload)");
    Object.defineProperty(failure, "payload", { value: undefined });
    assert.equal(is_command_failure(failure), true);
    assert.equal(is_command_failure(new Error(failure.message)), false);
    assert.equal(is_command_failure(new WebAssembly.RuntimeError("trap")), false);
    assert.equal(is_command_failure({ payload: undefined }), false);
    assert.equal(is_command_failure(null), false);
    const other = new Error("different component error");
    Object.defineProperty(other, "payload", { value: "failure" });
    assert.equal(is_command_failure(other), false);
});

test("Preview 1 preserves binary streams, arguments and exits", () => {
    const stdout = [];
    const stderr = [];
    const wasi = new Wasi(
        new Uint8Array([0, 128, 255]), ["demo"],
        (bytes) => stdout.push(...bytes),
        (bytes) => stderr.push(...bytes),
    );
    wasi.memory = new WebAssembly.Memory({ initial: 1 });
    const bytes = new Uint8Array(wasi.memory.buffer);
    const view = new DataView(bytes.buffer);
    const module = new WebAssembly.Module(
        new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]),
    );
    const api = wasi.imports(module)[WASI_MODULE];
    api.args_sizes_get(32, 36);
    assert.equal(view.getUint32(32, true), 2);
    assert.equal(view.getUint32(36, true), 9);
    api.args_get(64, 128);
    assert.equal(view.getUint32(68, true), 132);
    assert.deepEqual(
        bytes.slice(128, 137), new TextEncoder().encode("job\0demo\0"),
    );
    view.setUint32(0, 256, true);
    view.setUint32(4, 16, true);
    assert.equal(api.fd_read(0, 0, 1, 16), 0);
    assert.equal(view.getUint32(16, true), 3);
    view.setUint32(4, 3, true);
    for (const fd of [1, 2]) assert.equal(api.fd_write(fd, 0, 1, 20), 0);
    assert.deepEqual(stdout, [0, 128, 255]);
    assert.deepEqual(stderr, [0, 128, 255]);
    assert.equal(api.fd_write(3, 0, 1, 20), 8);
    assert.throws(
        () => api.proc_exit(7),
        (error) => error instanceof Exit && error.code === 7,
    );
});

test("Preview 1 propagates output limits and rejects invalid pointers", () => {
    const wasi = new Wasi(new Uint8Array(), [], () => {
        throw new Error("output limit");
    }, () => {});
    wasi.memory = new WebAssembly.Memory({ initial: 1 });
    const view = new DataView(wasi.memory.buffer);
    const module = new WebAssembly.Module(
        new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]),
    );
    const api = wasi.imports(module)[WASI_MODULE];
    view.setUint32(0, 256, true);
    view.setUint32(4, 1, true);
    assert.throws(() => api.fd_write(1, 0, 1, 20), /output limit/);
    view.setUint32(0, 65536, true);
    assert.throws(() => api.fd_read(0, 0, 1, 20), RangeError);
});

test("browser identity survives reload and detects duplicates", async () => {
    let saved = crypto.randomUUID();
    let occupied = false;
    globalThis.sessionStorage = {
        getItem: () => saved,
        setItem: (_, value) => { saved = value; },
    };
    globalThis.BroadcastChannel = class {
        postMessage(message) {
            if (occupied && message.type === "probe") queueMicrotask(() => {
                this.onmessage({ data: { ...message, type: "occupied" } });
            });
        }
    };
    const original = saved;
    assert.equal(await resolve_worker_id(), original);
    occupied = true;
    const duplicate = await resolve_worker_id();
    assert.notEqual(duplicate, original);
    assert.equal(saved, duplicate);
});
