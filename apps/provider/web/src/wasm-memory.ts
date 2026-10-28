// Restrict guest-defined memory before compilation. Imported memory is rejected
// by the loader. Only one unshared wasm32 memory per component is supported.
export function bound_memory(
    bytes: Uint8Array,
    max_bytes: number,
    budget: { memories: number },
): Uint8Array {
    let cursor = 8;
    const read = () => {
        let value = 0;
        let shift = 0;
        for (let index = 0; index < 5; index += 1) {
            const byte = bytes[cursor++];
            if (byte === undefined) throw new Error("Truncated WASM");
            value += (byte & 127) * 2 ** shift;
            if ((byte & 128) === 0) return value;
            shift += 7;
        }
        throw new Error("Invalid WASM integer");
    };
    const leb = (value: number): number[] => {
        const result = [];
        do {
            const byte = value % 128;
            value = Math.floor(value / 128);
            result.push(byte | (value ? 128 : 0));
        } while (value);
        return result;
    };
    while (cursor < bytes.length) {
        const start = cursor;
        const id = bytes[cursor++];
        const size = read();
        const end = cursor + size;
        if (end > bytes.length) throw new Error("Truncated WASM section");
        if (id !== 5) {
            cursor = end;
            continue;
        }
        const count = read();
        budget.memories += count;
        if (budget.memories > 1) {
            throw new Error("Browser supports one guest memory per component");
        }
        const section = [...leb(count)];
        for (let index = 0; index < count; index += 1) {
            const flags = read();
            if (flags > 1) throw new Error("Unsupported WASM memory type");
            const initial = read();
            const maximum = flags === 1 ? read() : 65_536;
            const limit = Math.min(maximum, Math.floor(max_bytes / 65_536));
            if (initial > limit) throw new Error("Initial memory exceeds limit");
            section.push(1, ...leb(initial), ...leb(limit));
        }
        if (cursor !== end) throw new Error("Invalid WASM memory section");
        const header = new Uint8Array([5, ...leb(section.length), ...section]);
        const output = new Uint8Array(start + header.length + bytes.length - end);
        output.set(bytes.subarray(0, start));
        output.set(header, start);
        output.set(bytes.subarray(end), start + header.length);
        return output;
    }
    return bytes;
}
