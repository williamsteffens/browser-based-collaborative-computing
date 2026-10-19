# WASM add job

A dependency-free Rust library that exports `add(i32, i32) -> i32`.
It uses the browser provider's numeric RPC interface and needs no host imports.
Integer overflow wraps at 32 bits.

From the repository root, install the WASM target and build the example:

```bash
rustup target add wasm32-unknown-unknown
cd apps/client/example-jobs/wasm-add
cargo build --target wasm32-unknown-unknown --release --locked
```

The module is `target/wasm32-unknown-unknown/release/wasm_add.wasm`, relative
to the example directory. This package builds independently of the native
workspace.

Start the broker and a browser provider as described in the
[provider instructions](../../../provider/README.md). Keep the provider at
<http://127.0.0.1:42069/provider/> running while submitting the job.

From the example directory, upload the module:

```bash
curl --fail-with-body http://127.0.0.1:42069/modules \
    -H 'Content-Type: application/wasm' \
    --data-binary @target/wasm32-unknown-unknown/release/wasm_add.wasm
```

Replace `HASH` below with the returned `hash`, then submit the job:

```bash
curl --fail-with-body http://127.0.0.1:42069/jobs \
    -H 'Content-Type: application/json' \
    -d '{
        "module_hash": "HASH",
        "rpc": {"function": "add", "arguments": [10, 23]},
        "parameters": {}
    }'
```

Replace `JOB_ID` with the returned `id` to retrieve its status:

```bash
curl --fail-with-body http://127.0.0.1:42069/jobs/JOB_ID
```

Once a browser provider finishes the job, the response contains:

```json
{
    "Completed": {
        "job_id": "JOB_ID",
        "success": true,
        "result": 33
    }
}
```
