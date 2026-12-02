# Hello world in Go with WASI Preview 2

This command prints `Hello, world!` with no arguments,
or greet the first argument: `Hello, Alice!`. Names containing spaces remain
a single argument. Neither command reads stdin.

## Build and run

The Go example uses [TinyGo's WASI Preview 2 support][tinygo], rather than
the standard Go toolchain's `GOOS=wasip1` target. Install TinyGo, a compatible
Go toolchain, and `wasm-tools` on PATH before building.

From the repository root:

```bash
go run example-jobs/hello-world/go/helloworld.go Alice

mkdir -p example-jobs/hello-world/go/build
tinygo build -target=wasip2 \
    -o example-jobs/hello-world/go/build/hello.wasm \
    example-jobs/hello-world/go/helloworld.go

wasmtime run example-jobs/hello-world/go/build/hello.wasm Alice
```

Upload the component and run it with a connected provider:

```bash
curl --fail-with-body --data-binary \
    @example-jobs/hello-world/go/build/hello.wasm \
    http://localhost:42069/programs/hello-go

curl --fail-with-body http://localhost:42069/programs/hello-go \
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

[tinygo]: https://tinygo.org/docs/guides/webassembly/wasi/
