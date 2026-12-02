# Monte Carlo as a WASI Preview 2 command

A dependency-free Rust job that reads `SAMPLES SEED` from stdin and estimates
pi by sampling points in the unit square. The fraction inside the unit quarter
circle, multiplied by four, estimates pi. Stdout contains the estimate with
12 decimal places and a newline. Errors and `--help` go to stderr; failures
return a nonzero exit status.

Samples must be in 1..1000000000, inclusive. The seed accepts any unsigned
64-bit integer, including zero. Input is limited to 128 bytes, including
whitespace. SplitMix64 supplies deterministic pseudorandom coordinates using
53 bits per coordinate, without OS randomness. Identical input gives repeatable
output for benchmark validation. This is a numerical sampling example, not a
cryptographic random generator. Printed decimal places do not imply accuracy;
sampling error typically decreases with the square root of the sample count.

Memory use is constant. Increase the sample count for heavier compute jobs.
Providers must enforce execution deadlines; a billion samples can take a long
time.

## Build and run

From this directory:

```bash
rustup target add wasm32-wasip2
cargo build --target wasm32-wasip2 --release --locked
echo '100000 42' | \
    wasmtime run target/wasm32-wasip2/release/monte-carlo.wasm
```

Output:

```text
3.140640000000
```

The component uses standard WASI command streams and needs no filesystem access.
Native execution:

```bash
echo '100000 42' | cargo run --release --locked
```

## Submit a job

From the repository root, with the broker and a provider running:

```bash
printf '100000 42\n' > /tmp/monte-carlo-input.txt
module_dir=example-jobs/monte-carlo/rust/target/wasm32-wasip2/release
python scripts/submit_wasi.py \
    --module "$module_dir/monte-carlo.wasm" \
    --input /tmp/monte-carlo-input.txt
```

The broker infers WASI Preview 2 from the component.

## Benchmark harness

The [Monte Carlo configuration][config] compares Chrome and native providers
at 1, 2, 4, and 8 providers, using 16 clients and 128 jobs per run. Sample
counts of 100,000, 1 million, 10 million, and 100 million increase processing
while keeping the seed at 42 and the output size at 15 bytes. Both provider
types execute the same WASI component.

Build the component and a native executable from this directory:

```bash
cargo build --target wasm32-wasip2 --release --locked
cargo build --release --locked
```

Generate the input files and reference outputs:

```bash
python3 - <<'PY'
from pathlib import Path
import subprocess

directory = Path("build")
directory.mkdir(exist_ok=True)
for samples in (100_000, 1_000_000, 10_000_000, 100_000_000):
    data = f"{samples} 42\n".encode()
    (directory / f"input-{samples}.txt").write_bytes(data)
    result = subprocess.run(
        ["target/release/monte-carlo"], input=data,
        capture_output=True, check=True,
    )
    (directory / f"expected-{samples}.txt").write_bytes(result.stdout)
PY
```

The harness checks returned outputs byte for byte against these references.
This validates consistency with the native executable, rather than the
statistical accuracy of the estimate. Run from the repository root:

```bash
python -m benchmarks.harness --config benchmarks/configs/monte_carlo.yml
```

## Verification

From this directory:

```bash
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo fmt -- --check
MONTE_CARLO_WASM="$PWD/target/wasm32-wasip2/release/monte-carlo.wasm" \
    cargo test --locked --test cli
```

The last command requires Wasmtime and the component built above. Tests check
reference random values, a repeatable estimate, seed bounds, input limits,
and error streams.

[config]: ../../../benchmarks/configs/monte_carlo.yml
