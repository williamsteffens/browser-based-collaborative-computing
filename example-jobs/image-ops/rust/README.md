# Image processing as a WASI command

This example is a general-purpose WASI command. It reads one PNG or JPEG from
stdin, applies operations from command-line arguments, and writes the final PNG
to stdout. Errors and help go to stderr. Success returns exit status zero;
failure returns a nonzero status.

```text
PNG/JPEG bytes → stdin → decode → image operations → encode → stdout → PNG
                              ↑
                       command arguments
```

The provider only needs to supply arguments and byte streams. It does not need
to understand image records, pixel encodings, or operation types. Those details
belong to this program.

Read [src/main.rs](src/main.rs) for the command and its stdin/stdout handling,
and [src/lib.rs](src/lib.rs) for the four image operations.

## Build and run

From the repository root:

```bash
cd example-jobs/image-ops/rust
rustup target add wasm32-wasip2
cargo build --target wasm32-wasip2 --release --locked
```

This produces a WASI Preview 2 command component at
`target/wasm32-wasip2/release/image-ops.wasm`. It exports the standard WASI
command entry point rather than a custom image-processing function.

Install [Wasmtime](https://wasmtime.dev/) if it is not already available, then
run the command with a real image:

```bash
wasmtime run target/wasm32-wasip2/release/image-ops.wasm \
    --grayscale --brightness 20 --flip-horizontal \
    < mona.jpg > output.png
```

The shell opens the input and output files; Wasmtime supplies their streams to
the program. No guest filesystem directories need to be exposed for this use.
Open `output.png` in an image viewer to inspect the final product.

The same Rust program also runs natively, which is useful while developing:

```bash
cargo run --release --locked -- \
    --grayscale --brightness 20 < input.png > output.png
```

## Operations

| Argument | Effect |
| --- | --- |
| `--grayscale` | Convert RGB to grayscale, preserving alpha. |
| `--invert` | Replace each RGB channel with `255 - channel`. |
| `--brightness AMOUNT` | Add a signed integer to RGB and clamp to 0..255. |
| `--flip-horizontal` | Mirror each row, moving complete RGBA pixels. |
| `--help` | Print usage to stderr without reading stdin. |

Operations execute left to right and can be repeated. Brightness accepts values
from -32768 to 32767. With no operations, the program decodes and re-encodes the
image as PNG. PNG input preserves decoded RGBA values and alpha through this
identity path; the encoded file bytes need not match. JPEG input has opaque
alpha after conversion. Image metadata is not preserved, and grayscale uses an
integer approximation of Rec. 601 luma on encoded RGB rather than a
color-managed conversion.

## Limits and data handling

Encoded input is limited to 64 MiB using a bounded stdin read. Dimensions are
checked before full pixel decoding so that the decoded RGBA buffer fits within
64 MiB. At most 64 operations are accepted. Decoder allocation limits are also
configured, but the codec library treats its allocation budget as best effort.

This is a whole-image implementation: it buffers the encoded input and decoded
pixels. Stdin/stdout make the execution interface generic; they do not make the
algorithm streaming or place a hard ceiling on total process memory. The
provider must still enforce a runtime memory ceiling, execution deadline, and
stdout/stderr byte limits. It should publish output only after a successful
exit; an encoding or stream error could leave partial PNG bytes on stdout.

## What changed from the WIT example

The custom `wit/world.wit`, generated guest bindings, JavaScript smoke test, and
npm setup have been removed. The entry point is now a normal Rust `main` using
`std::env::args`, `std::io::stdin`, and `std::io::stdout`.

WASI Preview 2 still uses standard interfaces defined in WIT internally. The
difference is that this project no longer maintains an image-specific WIT
contract. The Rust target supplies the standard WASI imports and command export.
There are no application-specific JavaScript bindings to generate for Wasmtime.

## Relationship to the provider

The current provider's numeric RPC path cannot run this command yet. It needs
a WASI execution path that:

1. Instantiates the command with the required WASI services.
2. Supplies the broker's arguments and input bytes to arguments and stdin.
3. Invokes the standard command entry point and captures stdout and stderr.
4. Reports exit status and stores the output bytes as the job result.

The native provider can use Wasmtime's WASI host support. A browser provider
needs a compatible browser host or shim and a loader for Preview 2 components,
such as jco-generated bindings. Supporting Preview 2 components is distinct from
supporting Preview 1 core modules; the runtime and artifact must match. Neither
the broker nor either provider is changed by this example.

## Verification

Run the native operation and command tests:

```bash
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo fmt -- --check
```

Run the same command tests against the actual WASI component with Wasmtime:

```bash
cargo build --target wasm32-wasip2 --release --locked
IMAGE_OPS_WASM="$PWD/target/wasm32-wasip2/release/image-ops.wasm" \
    cargo test --locked --test cli
```

The tests generate image inputs in memory and check the final decoded pixels,
all four operations, operation order, alpha preservation, JPEG input, identity
conversion, invalid input, invalid arguments, and separation of stdout/stderr.

References: [Rust WASI Preview 2 target][target] and
[image decoder limits][limits].

[target]: https://doc.rust-lang.org/rustc/platform-support/wasm32-wasip2.html
[limits]: https://docs.rs/image/latest/image/struct.Limits.html
