# Hello world in Rust with WASI Preview 2

This command prints `Hello, world!` with no arguments,
or greet the first argument: `Hello, Alice!`. Names containing spaces remain
a single argument. Neither command reads stdin.

## Build and run

From the repository root:

```bash
cargo run --manifest-path example-jobs/hello-world/rust/Cargo.toml -- Alice

rustup target add wasm32-wasip2
cargo build --manifest-path example-jobs/hello-world/rust/Cargo.toml \
    --target wasm32-wasip2 --release

wasmtime run \
    example-jobs/hello-world/rust/target/wasm32-wasip2/release/hello-world.wasm \
    Alice
```

Upload the component and run it:

```bash
curl --fail-with-body --data-binary \
    @example-jobs/hello-world/rust/target/wasm32-wasip2/release/hello-world.wasm \
    http://localhost:42069/programs/hello-rust

curl --fail-with-body http://localhost:42069/programs/hello-rust \
    -H 'Args: Alice'
```

Expected output:

```text
Hello, Alice!
```

Omit `Args` for `Hello, world!`, or use `-H 'Args: Alice Smith'` for
`Hello, Alice Smith!`. Repeated uploads get numbered names; use the `location`
returned by the upload response. The broker infers Preview 2 from each uploaded
component. See the [client guide](../../../apps/client/README.md) for job tracking
and execution response details.
