export const WASI_MODULE = "wasi_snapshot_preview1";
const MAX_STDOUT_BYTES = 16 * 1024 * 1024;

const ERRNO_SUCCESS = 0;
const ERRNO_BADF = 8;
const ERRNO_NOSYS = 52;

export class Exit extends Error {
    constructor(readonly code: number) {
        super(`WASM module exited with code ${code}`);
    }
}

/** Minimal WASI preview1 host, matching the native provider's. */
export class Wasi {
    memory?: WebAssembly.Memory;
    readonly stdout: Uint8Array<ArrayBuffer>[] = [];
    private stdoutSize = 0;
    private stdinOffset = 0;

    constructor(private readonly stdin: Uint8Array) {}

    imports(module: WebAssembly.Module): WebAssembly.Imports {
        const unsupported: WebAssembly.ModuleImports = {};
        for (const { name } of WebAssembly.Module.imports(module)) {
            unsupported[name] = () => ERRNO_NOSYS;
        }
        return {
            [WASI_MODULE]: {
                ...unsupported,
                fd_read: this.fdRead.bind(this),
                fd_write: this.fdWrite.bind(this),
                proc_exit: (code: number) => {
                    throw new Exit(code >>> 0);
                },
                // Modules get no arguments or environment variables.
                args_sizes_get: this.sizesGet.bind(this),
                environ_sizes_get: this.sizesGet.bind(this),
                args_get: () => ERRNO_SUCCESS,
                environ_get: () => ERRNO_SUCCESS,
            },
        };
    }

    private fdRead(fd: number, iovs: number, count: number, nread: number) {
        if (fd !== 0) return ERRNO_BADF;
        let total = 0;
        for (const buffer of this.iovecs(iovs, count)) {
            const chunk = this.stdin.subarray(
                this.stdinOffset,
                this.stdinOffset + buffer.length,
            );
            buffer.set(chunk);
            this.stdinOffset += chunk.length;
            total += chunk.length;
        }
        this.setUint32(nread, total);
        return ERRNO_SUCCESS;
    }

    private fdWrite(fd: number, iovs: number, count: number, nwritten: number) {
        if (fd !== 1) return ERRNO_BADF;
        let total = 0;
        for (const buffer of this.iovecs(iovs, count)) {
            if (this.stdoutSize + buffer.length > MAX_STDOUT_BYTES) {
                throw new Error("stdout exceeds 16 MiB");
            }
            this.stdout.push(buffer.slice());
            this.stdoutSize += buffer.length;
            total += buffer.length;
        }
        this.setUint32(nwritten, total);
        return ERRNO_SUCCESS;
    }

    private sizesGet(count: number, size: number) {
        this.setUint32(count, 0);
        this.setUint32(size, 0);
        return ERRNO_SUCCESS;
    }

    private view() {
        if (!this.memory) {
            throw new Error("WASI modules must export their memory");
        }
        return new DataView(this.memory.buffer);
    }

    // Typed arrays throw a RangeError for buffers outside the memory.
    private *iovecs(iovs: number, count: number) {
        const view = this.view();
        for (let index = 0; index < count; index++) {
            const entry = (iovs >>> 0) + index * 8;
            yield new Uint8Array(
                view.buffer,
                view.getUint32(entry, true),
                view.getUint32(entry + 4, true),
            );
        }
    }

    private setUint32(pointer: number, value: number) {
        this.view().setUint32(pointer >>> 0, value, true);
    }
}
