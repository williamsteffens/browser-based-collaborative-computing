# Mandelbrot as a WASI Preview 2 command

A dependency-free Rust job that reads `WIDTH HEIGHT ITERATIONS` from stdin
and renders the Mandelbrot set to stdout as a binary grayscale PGM (`P5`).
Errors and `--help` go to stderr; failures return a nonzero exit status.

The image samples pixel centers in the complex plane from -2 to 1 on the real
axis and -1.5 to 1.5 on the imaginary axis. Pixels that reach the iteration
limit are black; escaped points become darker with more iterations. Square
images preserve the aspect ratio of this fixed viewport.

Dimensions must each be in 1..4096 and iterations in 1..1000000, inclusive.
Input is limited to 128 bytes, including whitespace. The renderer buffers one
row, with at most 16 MiB of pixel output. Increase dimensions or iterations for
heavier compute jobs. Providers must enforce execution deadlines and output
limits; the largest accepted workload can take a long time.

## Build and run

From this directory:

```bash
rustup target add wasm32-wasip2
cargo build --target wasm32-wasip2 --release --locked
echo '800 800 1000' | \
    wasmtime run target/wasm32-wasip2/release/mandelbrot.wasm > output.pgm
```

Open `output.pgm` with an image viewer that supports PGM. The component uses
standard WASI command streams and needs no filesystem access. Native execution:

```bash
echo '800 800 1000' | cargo run --release --locked > output.pgm
```

## Submit a job

For named execution, run from this directory with a provider connected:

```bash
curl --fail-with-body --data-binary \
    @target/wasm32-wasip2/release/mandelbrot.wasm \
    http://localhost:42069/programs/mandel

curl --fail-with-body http://localhost:42069/programs/mandel \
    -H 'Stdin: 800 800 1000' -o output.pgm
```

Use the upload response's location if the name receives a numeric suffix.
Dimensions and iteration count belong in `Stdin`, not `Args`.

From the repository root, with the broker and a provider running:

```bash
printf '800 800 1000\n' > /tmp/mandelbrot-input.txt
module_dir=example-jobs/mandelbrot/rust/target/wasm32-wasip2/release
python scripts/submit_wasi.py \
    --module "$module_dir/mandelbrot.wasm" \
    --input /tmp/mandelbrot-input.txt --output /tmp/mandelbrot.pgm
```

The broker infers WASI Preview 2 from the component. Publish image output only
after successful execution, since a stream failure can leave partial bytes.

## Benchmark harness

The [Mandelbrot configuration][config] compares Chrome and native providers
at 1, 2, 4, and 8 providers, using 16 clients and 128 jobs per run.
All tasks render an 800x800 image; iteration limits of 100, 500, 1000,
and 5000 vary execution work while keeping output size constant.

Prepare the component and native executable from this directory:

```bash
cargo build --target wasm32-wasip2 --release --locked
cargo build --release --locked
```

Generate input files and reference images with the native executable:

```bash
python3 - <<'PY'
from pathlib import Path
import subprocess

directory = Path("build")
directory.mkdir(exist_ok=True)
for iterations in (100, 500, 1000, 5000):
    data = f"800 800 {iterations}\n".encode()
    (directory / f"input-{iterations}.txt").write_bytes(data)
    result = subprocess.run(
        ["target/release/mandelbrot"], input=data,
        capture_output=True, check=True,
    )
    (directory / f"expected-{iterations}.pgm").write_bytes(result.stdout)
PY
```

Run from the repository root:

```bash
python -m benchmarks.harness --config benchmarks/configs/mandelbrot.yml
```

The harness checks each returned image byte for byte against its reference.
These reference images validate consistency with the native executable; they
do not independently establish the mathematical correctness of the renderer.
The configured providers both execute the same WASI component on the CPU.

## Verification

From this directory:

```bash
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo fmt -- --check
MANDELBROT_WASM="$PWD/target/wasm32-wasip2/release/mandelbrot.wasm" \
    cargo test --locked --test cli
```

The last command requires Wasmtime and the component built above. Tests check
known escape counts, image bytes, symmetry, input limits, and error streams.

[config]: ../../../benchmarks/configs/mandelbrot.yml
