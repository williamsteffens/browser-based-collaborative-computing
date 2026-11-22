# Add as a WASI command

A dependency-free Rust command that reads exactly two whitespace-separated
signed 32-bit integers from stdin and writes their sum followed by a newline
to stdout. Overflow wraps at 32 bits.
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

Both providers support this command through WASI execution; the broker infers the version.
From the repository root, with the broker and a provider running:

```bash
printf '10 23\n' > /tmp/add-input.txt
python scripts/submit_wasi.py \
    --module example-jobs/add/rust/target/wasm32-wasip2/release/add.wasm \
    --input /tmp/add-input.txt
```

The output is `33` followed by a newline. See the
[image example](../../image-ops/rust/README.md) for binary stdin/stdout.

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
