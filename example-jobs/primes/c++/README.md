# Prime counting WASI command

A C++ WASI Preview 1 command that counts primes strictly below its `LIMIT`
argument and writes the count followed by a newline to stdout. For example,
`primes 1000000` prints `78498`. Invalid limits fail with a message on stderr;
limits must be between zero and one billion.

The sieve reserves about 60 MiB of linear memory. Large limits may exceed the
provider's execution timeout; start with one million.

## Build

From the repository root, using a WASI SDK installation with Preview 1 support:

```bash
"$WASI_SDK/bin/clang++" --target=wasm32-wasip1 -std=c++14 -O3 \
    -fno-exceptions -fno-rtti \
    -o example-jobs/primes/c++/primes.wasm example-jobs/primes/c++/primes.cpp
```

The checked-in `primes.wasm` is a Preview 1 core command module.

## Submit

With the broker and a native or browser provider running:

```bash
python scripts/submit_wasi.py \
    --module example-jobs/primes/c++/primes.wasm \
    --wasi-version preview1 -- 1000000
```

The script submits a `wasi_command`, waits for completion, and downloads stdout
and stderr. The output is `78498` followed by a newline.

## Benchmark

The [prime benchmark](../../../benchmarks/configs/prime_compute.yml) runs four
limits and checks stdout against the files in `expected/`:

```bash
python -m benchmarks.harness \
    --config benchmarks/configs/prime_compute.yml
```
