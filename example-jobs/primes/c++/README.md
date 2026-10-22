# Prime counting WASM job

An import-free C++ module for the native and web providers' numeric RPC interface.
`count_primes(limit: i32) -> i32` counts primes strictly below `limit`.
For example, `count_primes(1000000)` returns `78498`.
Negative limits or limits above `1000000000` return `-1`.

The sieve reserves about 60 MiB of linear memory. Large limits may exceed the
provider's execution timeout; start with one million.

## Build

From the repository root, using a WASI SDK installation:

```bash
"$WASI_SDK/bin/clang++" --target=wasm32-unknown-unknown -std=c++14 -O3 \
    -nostdlib -fno-builtin -fno-exceptions -fno-rtti -Wl,--no-entry \
    -o example-jobs/primes/primes.wasm example-jobs/primes/primes.cpp
```

A regular Clang installation with the WebAssembly target and `wasm-ld` also
works: replace `"$WASI_SDK/bin/clang++"` with `clang++`.
The module has no host imports and does not use WASI or the `bbcc` ABI.

## Submit

With the broker and a native or web provider running, upload the module:

```bash
curl --fail-with-body http://127.0.0.1:42069/modules \
    -H 'Content-Type: application/wasm' \
    --data-binary @example-jobs/primes/primes.wasm
```

Replace `HASH` with the returned `hash`, then submit:

```bash
curl --fail-with-body http://127.0.0.1:42069/jobs \
    -H 'Content-Type: application/json' \
    -d '{
        "module_hash":"HASH",
        "rpc": {"function":"count_primes","arguments":[1000000]}
    }'
```

Use the returned job `id` to retrieve its status:

```bash
curl --fail-with-body http://127.0.0.1:42069/jobs/JOB_ID
```

The completed job has `success: true` and numeric `result: 78498`.
