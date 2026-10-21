# CI and release pipeline

Pull requests run formatting, linting, tests, a real broker/provider round trip,
and a containerized broker/provider round trip. Version tags repeat these checks
before publishing Linux binaries and a broker image. Publishing does not deploy
a server.

## Files and responsibilities

| File | Purpose |
| --- | --- |
| `.github/workflows/ci.yml` | Required checks for pull requests and `main`. |
| `.github/workflows/release.yml` | Check a tag, then publish binaries and GHCR. |
| `.github/workflows/gpu.yml` | Manually run workloads on a native GPU runner. |
| `scripts/ci_smoke.py` | Verify a real HTTP job from submission to result. |
| `Dockerfile` | Build separate broker, provider, and optional GPU images. |
| `compose.yaml` | Start the broker and CPU providers together. |
| `compose.gpu.yaml` | Optional native Linux Mesa/Vulkan provider override. |
| `.dockerignore` | Restrict the Docker build context to workspace inputs. |
| `rust-toolchain.toml` | Pin Rust and install Clippy and rustfmt. |
| `rustfmt.toml` | Use four spaces and an 80-column formatting target. |
| `.github/dependabot.yml` | Propose weekly action and Docker image updates. |
| `.github/actionlint.yaml` | Declare the custom GPU label for workflow linting. |

## Pull request checks

For local formatting, Clippy, and workspace tests, run:

```bash
cargo ci
```

To apply formatting and automatic Clippy fixes before running those checks:

```bash
cargo ci --fix
```

Fix mode edits workspace source files, including files with uncommitted or
staged changes. It does not stage or commit the edits. Review them with
`git diff`. Clippy only applies supported automatic fixes; remaining warnings
and failing tests still need manual changes. Fix mode formats again after
Clippy, then runs the normal checks and stops at the first failure.

These local commands do not run the additional smoke, benchmark, or container
checks described below.

CI runs on pull requests, pushes to `main`, and manual dispatches. Its three jobs
run independently, so a formatting failure does not hide test results. A newer
commit cancels the previous CI run for the same branch or pull request.

**Formatting and Clippy** runs:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

Formatting checks do not modify files. Clippy treats warnings as failures and
checks test and benchmark code as well as application code. Run `cargo fmt --all`
locally before committing formatting changes.

**CPU tests and job smoke test** runs:

```bash
cargo test --workspace --locked -- --skip gpu_
cargo build --locked -p broker -p provider
cargo bench --workspace --locked --no-run
python3 scripts/ci_smoke.py
```

The name filter skips the existing `gpu_` tests; those tests are still compiled.
Keep that prefix for new tests requiring GPU execution. CPU tests continue to
cover all workspace members, including the runtime and transport crates.

The smoke script starts actual broker and provider processes on localhost. It
submits vector addition through the HTTP API, waits for completion, and verifies
the numeric result. It has bounded waits, prints process logs, and terminates
both processes on success or failure. It uses only Python's standard library.

**Broker container** checks the default broker image build, then builds and
starts the CPU Compose stack. It waits for broker health and submits a real job
using `scripts/ci_smoke.py --broker-url http://127.0.0.1:42069`. This checks
provider registration and computation as well as broker startup. It always
attempts to print logs and remove the stack. This job does not publish images.
Its existing check name is preserved for branch protection rules.

The Rust setup action caches Cargo dependencies and build output. `--locked`
prevents builds from silently changing dependency versions in `Cargo.lock`.
Rust is pinned to 1.99.0, matching the compiler used when adding the pipeline.
Update both `rust-toolchain.toml` and the Docker builder image when upgrading it.

The workspace currently has no browser app source or frontend package manifest,
so there is no npm build or browser test job. The native client placeholder is
also outside the Cargo workspace and is not included in workspace checks.

## Releases

After merging the workflows into `main`, publish a version with:

```bash
git switch main
git pull --ff-only
git tag v0.1.0
git push origin v0.1.0
```

Pushing a tag matching `v[0-9]*` triggers the release workflow. It calls the same
CI workflow against that tag's commit. Publishing runs only after all three CI
jobs pass; it does not rely on an earlier green check for a different commit.
GPU tests remain a separate manual check and are not a release gate.

The publish job builds optimized broker and provider binaries and creates:

- `bbcc-linux-x86_64.tar.gz`, containing both executables.
- `SHA256SUMS`, to verify the downloaded archive.
- A GitHub Release with generated notes and the broker image digest.
- `ghcr.io/<owner>/<repository>/broker:<version>`.
- `ghcr.io/<owner>/<repository>/broker:sha-<commit>`.

The archive targets Linux x86_64 on Ubuntu 24.04 with dynamic system libraries;
it is not a portable static build. Native GPU execution also requires compatible
GPU drivers. The broker image targets Linux amd64 and contains its runtime
dependencies. Windows, macOS, and ARM release builds are not configured.

Publishing uses GitHub's automatic `GITHUB_TOKEN`. The publish job alone receives
`contents: write` and `packages: write`; ordinary CI has read-only access. No
personal access token is needed. Organization policies may need to allow package
publishing. Set the GHCR package visibility to public if anonymous pulls are
desired; otherwise authenticate before pulling it.

Images use a version tag and a commit tag. Release notes record the digest so a
deployment can select the exact image even if a tag is later changed. There is
no mutable `latest` tag. Use a new version tag for each release; attempting to
recreate an existing GitHub Release will fail.

## Running the container

For a broker plus CPU providers, scaling, and optional Linux GPU support, see
the [Docker guide](docker.md).

Build and run locally:

```bash
docker build -t bbcc-broker .
docker run --rm -p 127.0.0.1:42069:42069 bbcc-broker
curl --fail http://127.0.0.1:42069/health
```

The multi-stage Dockerfile leaves the compiler and source in the builder stage.
The final image runs as a non-root user and binds to `0.0.0.0` inside the container
so Docker can forward requests. It includes an HTTP health check and serves the
broker API; this branch has no frontend assets to package.

Broker state is in memory. Removing or restarting the container loses registered
providers, modules, queued jobs, assignments, and results. A volume alone does
not add persistence. Deploy between workloads until persistent state is added.

## GPU tests

Register a Linux x86_64 self-hosted GitHub runner with the labels `self-hosted`,
`linux`, `x64`, and `gpu`. It needs a compatible GPU, working drivers, Rust build
dependencies, and a current runner version compatible with the checkout action.

Once the workflow is on the default branch, select **Actions → GPU tests → Run
workflow** and choose a trusted branch or tag. It runs:

```bash
cargo test --locked -p runtime -- gpu_
```

No GPU job runs automatically on pull requests. Without a matching online runner,
a manual run remains queued. These are native GPU tests; they do not verify
browser WebGPU, WebGL, or WASM execution.

## Repository setup

After the first CI run, configure the `main` branch ruleset to require:

- `Formatting and Clippy`.
- `CPU tests and job smoke test`.
- `Broker container`.

Require pull requests before merging, and restrict version tag creation to
maintainers if releases should be controlled. The workflow files themselves do
not change repository rules or publish anything until their triggers run.

Automated server deployment is intentionally deferred. The next step, once a host
is chosen, is a deployment job that consumes the published digest, starts that
image, checks health, and can restore the previous digest if startup fails.

References: [Rust toolchain setup][rust], [publishing images][images], and
[GitHub deployment environments][environments].

[rust]: https://github.com/actions-rust-lang/setup-rust-toolchain
[images]: https://docs.github.com/en/actions/tutorials/publish-packages/publish-docker-images
[environments]: https://docs.github.com/en/actions/concepts/workflows-and-actions/deployment-environments
