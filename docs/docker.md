# Running with Docker

Install Docker Engine with the Compose plugin on Linux, or Docker Desktop on
Windows/macOS. When running commands in WSL, enable your distro under Docker
Desktop's **Settings > Resources > WSL Integration**. Check the setup with
`docker version` and `docker compose version`.

## Start the CPU stack

From the repository root:

```bash
docker compose up --build
```

This builds and starts a broker and one CPU provider. The broker is available at
`http://127.0.0.1:42069`. Its API examples are in the
[client guide](../apps/client/README.md). No host Rust installation is needed;
Docker builds the binaries with the pinned Rust toolchain.

HEFT is the default scheduler. Select FIFO by setting `BROKER_SCHEDULER` when
starting Compose:

```bash
BROKER_SCHEDULER=fifo docker compose up --build
```

Set it to `heft` or leave it unset to use HEFT. The broker rejects other values.

Use `--detach` to run in the background, and inspect or stop the stack with:

```bash
docker compose ps
docker compose logs --follow
(or docker compose logs -f [image])
docker compose down
```

Start three CPU providers with:

```bash
docker compose up --build --scale provider=3
```

Each replica registers its own worker ID. Providers do not need host ports.
There are no fixed container names, allowing Compose to create multiple
replicas.

## Overview

The Dockerfile has separate `broker` and `provider` targets. They share source
and runtime base stages, but build only the binary each target needs. Final
images contain the executable and runtime libraries, running as UID 10001.
The compiler and build output stay in the builder stages.

Compose creates a network where the service name `broker` resolves to the broker
container. Providers use `http://broker:42069`; `localhost` inside a provider
would refer to that provider container. Only the broker publishes a host port,
bound to `127.0.0.1` so the default stack is accessible from your own machine.

The broker listens on `0.0.0.0` inside its container. Its `/health` endpoint is
checked by Docker, and Compose waits for it to be healthy before starting
providers. The provider's existing retry logic handles transient connection
failures after startup.

The `.dockerignore` allowlist includes every Cargo workspace member, including
`xtask`, while excluding local build output and `.env` files.

Changes to Rust source need another `docker compose up --build`. This setup
packages release binaries; for quick edit/check cycles, use Cargo on the host.
PostgreSQL stores jobs, tasks, results, and WASM modules in the `postgres-data`
volume. Flyway applies the broker migrations before the broker starts. Provider
registrations and heartbeats are still process-local; a broker restart requeues
interrupted tasks, which may then execute again.

## Verify a complete job

With the stack running, use Python 3 on the host:

```bash
python3 scripts/ci_smoke.py --broker-url http://127.0.0.1:42069
```

On Windows, use `python` or `py -3` if that is how Python is installed. The
script submits vector addition, waits for completion, and checks the result.
GitHub Actions runs the same check against the CPU Compose stack.

## Build and run individual images

Build each image from the repository root:

```bash
docker build --target broker -t bbcc-broker .
docker build --target provider -t bbcc-provider .
```

`--target` selects the Dockerfile stage, and `-t` names the resulting image.
The final `.` uses the current directory as the build context. These commands
build images without starting containers.

Plain `docker build -t bbcc-broker .` still selects the broker, preserving the
existing release image build.

To run only the broker in the foreground:

```bash
docker run --rm -p 127.0.0.1:42069:42069 bbcc-broker
```

The API is available at `http://127.0.0.1:42069`. Press Ctrl+C to stop it;
`--rm` removes the container after it exits and keeps the image.

To run both applications without Compose, create a shared network and start
the broker in the background instead:

```bash
docker network create bbcc
docker run --detach --rm --name broker --network bbcc \
    -p 127.0.0.1:42069:42069 bbcc-broker
docker run --detach --rm --name provider --network bbcc \
    bbcc-provider --broker http://broker:42069 --runtime cpu
```

The shared network lets the provider resolve `broker` by its container name.
Arguments after `bbcc-provider` are passed to the provider executable.

Stop both containers and remove the network when finished:

```bash
docker stop provider broker
docker network rm bbcc
```

## Optional GPU provider on native Linux (not test)

`compose.gpu.yaml` replaces the CPU provider with a GPU provider. It targets
native Linux hosts with a Mesa-supported Vulkan GPU, such as compatible Intel
or AMD hardware. It adds the Vulkan loader and Mesa drivers to the provider
image, passes through one render device, and adds its numeric group ID to the
non-root container user. A display server is not required.

Find your render node and its group ID on the Docker host:

```bash
ls -l /dev/dri/renderD*
export GPU_RENDER_DEVICE=/dev/dri/renderD128
export GPU_RENDER_GID=$(stat -c '%g' "$GPU_RENDER_DEVICE")
docker compose -f compose.yaml -f compose.gpu.yaml up --build
```

Use both `-f` arguments for subsequent commands, including `logs` and `down`:

```bash
docker compose -f compose.yaml -f compose.gpu.yaml logs provider
docker compose -f compose.yaml -f compose.gpu.yaml down
```

Check the provider's `GPU:` and `Backend:` log messages to confirm the adapter
selected by wgpu. Mesa can expose software adapters; starting successfully alone
does not prove hardware acceleration. You can run the smoke test against this
stack too, but it verifies arithmetic rather than which adapter executed it.

This override has not been verified on physical GPU hardware. It does not set
up NVIDIA drivers, Docker Desktop GPU forwarding, or macOS Metal access. Those
require a host-specific configuration; run the provider natively with
`cargo run -p provider -- --runtime gpu` where supported, or use the CPU stack.

References: [Compose networking][networking], [startup order][startup], and
[Docker Desktop with WSL][wsl].

[networking]: https://docs.docker.com/compose/how-tos/networking/
[startup]: https://docs.docker.com/compose/how-tos/startup-order/
[wsl]: https://docs.docker.com/desktop/features/wsl/
