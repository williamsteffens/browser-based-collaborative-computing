// Optional bounded cache of downloaded WASM modules, keyed by content hash.
// Modules are content-addressed, so cached bytes never need invalidation.
// A capacity of zero disables caching: every job downloads the module again.
export class ModuleCache {
    private entries = new Map<string, Uint8Array>();

    constructor(private capacity: number) {}

    get enabled(): boolean {
        return this.capacity > 0;
    }

    get(hash: string): Uint8Array | undefined {
        return this.entries.get(hash);
    }

    set(hash: string, bytes: Uint8Array): void {
        if (this.capacity <= 0 || this.entries.has(hash)) return;
        // Bound memory for long-lived provider tabs; evict the oldest.
        if (this.entries.size >= this.capacity) {
            this.entries.delete(this.entries.keys().next().value!);
        }
        this.entries.set(hash, bytes);
    }
}
