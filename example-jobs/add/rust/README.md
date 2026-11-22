# Add as a WASI command

A dependency-free Rust command that reads exactly two whitespace-separated
signed 32-bit integers from stdin and writes their sum followed by a newline
to stdout. Overflow wraps at 32 bits, matching the original numeric example.
Errors and help go to stderr. Success returns exit status zero; failure returns
a nonzero status. Input is limited to 128 bytes, including whitespace.

## Build and run

From the repository root:

```bash
cd example-jobs/add/rust
rustup target add wasm32-wasip2
cargo build --target wasm32-wasip2 --release --locked
```

The WASI Preview 2 command component is
`target/wasm32-wasip2/release/add.wasm`. With Wasmtime installed:

```bash
echo '10 23' | wasmtime run target/wasm32-wasip2/release/add.wasm
```

Output:

```text
33
```

Input and output can also be redirected through files:

```bash
printf '10 23\n' > input.txt
wasmtime run target/wasm32-wasip2/release/add.wasm \
    < input.txt > output.txt
```

For native execution:

```bash
echo '10 23' | cargo run --release --locked
```

The operands belong on stdin, rather than in command-line arguments. Use
`--help` to print usage to stderr without requiring input.

## Provider integration

The entry point is now a regular Rust `main`, using standard WASI services for
stdin, stdout, stderr, and arguments. No custom WIT contract or generated
application bindings are required. Preview 2 still uses the Component Model
and standard WASI interfaces internally.

This replaces the old core WASM `add(i32, i32)` export. The existing broker and
provider numeric RPC path cannot invoke the rewritten example. A compatible
provider must supply WASI services, feed input bytes to stdin, run the command,
and collect stdout, stderr, and exit status. Provider changes are separate from
this example. See the [image example](../../image-ops/rust/README.md) for the
same execution model applied to binary image data.

## Verification

Run native command tests and code checks:

```bash
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo fmt -- --check
```

After building the WASI component, run the same tests through Wasmtime:

```bash
ADD_WASM="$PWD/target/wasm32-wasip2/release/add.wasm" \
    cargo test --locked --test cli
```

The tests cover normal and negative values, overflow, malformed input, input
limits, help, errors, and separation of stdout from stderr.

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
        "module_hash": "hash",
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
