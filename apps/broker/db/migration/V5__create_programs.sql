CREATE TABLE programs (
    name TEXT PRIMARY KEY,
    module_hash TEXT NOT NULL REFERENCES wasm_modules (hash),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
