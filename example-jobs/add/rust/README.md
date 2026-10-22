# WASM add job

A dependency-free Rust library that exports `add(i32, i32) -> i32`.
It uses the browser provider's numeric RPC interface and needs no host imports.
Integer overflow wraps at 32 bits.

From the repository root, install the WASM target and build the example:

```bash
rustup target add wasm32-unknown-unknown
cd example-jobs/add/rust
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
    --data-binary @target/wasm32-unknown-unknown/release/add.wasm
```

Replace `HASH` below with the returned `hash`, then submit the job:

```bash
curl --fail-with-body http://127.0.0.1:42069/jobs \
    -H 'Content-Type: application/json' \
    -d '{
        "module_hash": "f6b4883859a54041c2f262d8c5d070e80a15d32d67b4b545477b6893d5725298",
        "rpc": {"function": "add", "arguments": [10, 23]}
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
