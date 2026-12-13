# Byte inversion as a WASI Preview 2 command

A dependency-free Rust benchmark job that reads binary stdin, inverts each
byte a configurable number of times, and writes binary stdout of the same size.
It takes exactly one command-line argument: `INVERSION_COUNT`, an unsigned
32-bit integer. Errors and `--help` go to stderr; failure returns a nonzero
exit.

- `0`: pass input through unchanged, as an I/O baseline.
- `1`: invert each byte once (`255 - byte`).
- `2`: perform two inversions, restoring the original bytes.
- Higher counts repeat the work; odd counts invert, even counts restore.

The implementation processes chunks of up to 64 KiB and performs a full
inversion pass over each chunk for every repetition. `std::hint::black_box`
is applied after each pass to inhibit compiler elimination of repeated work.
This is an optimization barrier, not additional useful computation; benchmark
timings also include memory access, loop overhead, and WASI stream operations.

For an input of N bytes and a count of K, the job performs K*N byte inversions
and produces N output bytes. Counting only workload input and output, this is
K/2 inversions per transferred byte. This excludes the executable, protocol
traffic, and repeated transfers along the framework's data path.

Use large payloads with low counts to investigate data-intensive execution.
Increasing the count changes the processing-to-transfer ratio without changing
payload sizes; high counts need not remain data-transfer-bound. Runtime memory,
execution deadlines, and stream limits still apply. Output can be partial if
execution fails, so only publish it after a successful exit.

## Build and run

From this directory:

```bash
rustup target add wasm32-wasip2
cargo build --target wasm32-wasip2 --release --locked

wasmtime run target/wasm32-wasip2/release/byte-inversion.wasm 1 \
    < input.bin > output.bin

cargo run --release --locked -- 1 < input.bin > output.bin
```

## Generate reproducible benchmark data

From this directory, generate three 1 MiB inputs with different
compressibility, and the expected output of each for odd pass counts. Even
counts use the input itself as the expected output:

| Input | Content | gzip ratio |
|---|---|---|
| `input.bin` | random bytes | ~1 (incompressible) |
| `text.bin` | random words from a fixed vocabulary | ~3 |
| `zeros.bin` | zero bytes | ~1000 |

```bash
python3 - <<'PY'
from pathlib import Path
import random

SIZE = 1024 * 1024
WORDS = """the of and to in is that for it as was with be by on not he this are
or his from at which but have an they you were her she there would their we
him been has when who will more no if out so said what up its about into than
them can only other new some could time these two may then do first any my now
such like our over man me even most made after also did many before must
through back years where much your way well down should because each just those
people how too little state good very make world still own see men work long
get here between both life being under never day same another know while last
might us great old year off come since against go came right used take three
data value result provider broker module blob job task worker queue network
""".split()

directory = Path("build")
directory.mkdir(exist_ok=True)
rng = random.Random(42)
inputs = {
    "input": rng.randbytes(SIZE),
    "text": " ".join(rng.choice(WORDS) for _ in range(SIZE // 3))
        .encode()[:SIZE],
    "zeros": bytes(SIZE),
}
for name, data in inputs.items():
    assert len(data) == SIZE
    (directory / f"{name}.bin").write_bytes(data)
    inverted = "inverted" if name == "input" else f"{name}-inverted"
    (directory / f"{inverted}.bin").write_bytes(bytes(255 - b for b in data))
PY
```

Change the byte count to vary payload size, or generate every size used by the
ET4 configs at once with `python3 generate_inputs.py 64k 1m 16m`, which writes
`build/{random,text,zeros}-<size>.bin` and their `-inverted.bin` outputs. Compression should initially be
disabled when comparing execution environments.

## Submit a named program

With the broker and a provider running:

```bash
curl --fail-with-body --data-binary \
    @target/wasm32-wasip2/release/byte-inversion.wasm \
    http://localhost:42069/programs/byte-inversion

curl --fail-with-body http://localhost:42069/programs/byte-inversion \
    -H 'Args: 1' -H 'Stdin: example' -o output.bin
```

Use the returned location if a repeated upload receives a numbered name.
`Stdin` is only for small text inputs. For binary benchmark files, submit stdin
as a blob through `/jobs`, as described in the [client guide][client].

## Benchmark harness

The [byte-inversion configuration][config] compares Chrome and native providers
at 1, 2, 4, and 8 providers, using 16 concurrent clients and 128 jobs per run.
It uses the same input for 0, 1, 10, and 100 passes. Zero is a pass-through
baseline; one pass is the primary data-intensive case. Higher counts increase
processing work without changing the input or output size.

After building and preparing `build/input.bin` and `build/inverted.bin`, run
from the repository root:

```bash
python -m benchmarks.harness --config benchmarks/configs/byte_inversion.yml
```

If you already have an input file, preserve it and generate its expected
one-pass output from this directory:

```bash
python3 - <<'PY'
from pathlib import Path

data = Path("build/input.bin").read_bytes()
Path("build/inverted.bin").write_bytes(bytes(255 - byte for byte in data))
PY
```

After building the component and generating the files above, use this task in
a harness configuration. Paths are relative to the repository root:

```yaml
tasks:
    - name: byte-inversion-1m-1pass
      module: "example-jobs/byte-inversion/rust/target/\
        wasm32-wasip2/release/byte-inversion.wasm"
      args: ["1"]
      stdin: example-jobs/byte-inversion/rust/build/input.bin
      expected_stdout: example-jobs/byte-inversion/rust/build/inverted.bin
```

For even counts, set `expected_stdout` to the input file. Use the same module,
payload, and inversion count for browser and native comparisons. State whether
initial client uploads are included in measured latency; provider input
retrieval and output transfers remain part of end-to-end job execution.

## Verification

From this directory:

```bash
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo fmt -- --check

BYTE_INVERSION_WASM="$PWD/target/wasm32-wasip2/release/byte-inversion.wasm" \
    cargo test --locked --test cli
```

The last command requires Wasmtime and the component built above. Tests check
all byte values, chunk boundaries, zero/odd/even counts, empty input, invalid
arguments, and separation of stdout and stderr.

[client]: ../../../apps/client/README.md
[config]: ../../../benchmarks/configs/byte_inversion.yml
