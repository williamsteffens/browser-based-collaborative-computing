export const WASI_MODULE = "wasi_snapshot_preview1";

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
    private stdinOffset = 0;

    private readonly arguments: Uint8Array[];

    constructor(
        private readonly stdin: Uint8Array,
        args: string[],
        private readonly writeStdout: (bytes: Uint8Array) => void,
        private readonly writeStderr: (bytes: Uint8Array) => void,
    ) {
        const encoder = new TextEncoder();
        this.arguments = ["job", ...args].map((arg) => encoder.encode(`${arg}\0`));
    }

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
                args_sizes_get: (count: number, size: number) => {
                    this.setUint32(count, this.arguments.length);
                    this.setUint32(size, this.arguments.reduce(
                        (sum, arg) => sum + arg.length, 0,
                    ));
                    return ERRNO_SUCCESS;
                },
                environ_sizes_get: this.sizesGet.bind(this),
                args_get: (pointers: number, buffer: number) => {
                    const memory = new Uint8Array(this.view().buffer);
                    for (const arg of this.arguments) {
                        this.setUint32(pointers, buffer);
                        memory.set(arg, buffer);
                        pointers += 4;
                        buffer += arg.length;
                    }
                    return ERRNO_SUCCESS;
                },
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
        if (fd !== 1 && fd !== 2) return ERRNO_BADF;
        let total = 0;
        for (const buffer of this.iovecs(iovs, count)) {
            if (fd === 1) this.writeStdout(buffer);
            else this.writeStderr(buffer);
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
