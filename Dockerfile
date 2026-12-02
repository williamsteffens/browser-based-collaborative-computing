FROM rust:1.100.0-bookworm AS source

WORKDIR /build
COPY . .

FROM source AS broker-builder
RUN cargo build --release --locked -p broker

FROM source AS provider-builder
RUN cargo build --release --locked -p provider

FROM node:22-bookworm-slim AS provider-web-builder
WORKDIR /web
COPY apps/provider/web/package*.json ./
RUN npm ci
COPY apps/provider/web/ ./
RUN npm run build

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install --yes --no-install-recommends \
        ca-certificates libgcc-s1 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home app

USER app

FROM runtime AS provider

COPY --from=provider-builder /build/target/release/provider \
    /usr/local/bin/provider

ENTRYPOINT ["provider"]
CMD ["--broker", "http://broker:42069", "--runtime", "cpu"]

# Optional native Linux Mesa/Vulkan runtime; selected by compose.gpu.yaml.
FROM provider AS provider-gpu

USER root
RUN apt-get update \
    && apt-get install --yes --no-install-recommends \
        libvulkan1 mesa-vulkan-drivers \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -m 0700 -o app /home/app/runtime
ENV XDG_RUNTIME_DIR=/home/app/runtime
USER app

CMD ["--broker", "http://broker:42069", "--runtime", "gpu"]

# Keep the broker last so plain `docker build .` still builds the broker.
FROM runtime AS broker

USER root
RUN apt-get update \
    && apt-get install --yes --no-install-recommends curl \
    && rm -rf /var/lib/apt/lists/*

COPY --from=broker-builder /build/target/release/broker /usr/local/bin/broker
COPY --from=provider-web-builder /web/dist /opt/bbcc/provider
ENV BROKER_PROVIDER_ROOT=/opt/bbcc/provider

USER app
EXPOSE 42069

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl --fail --silent http://127.0.0.1:42069/health || exit 1

ENTRYPOINT ["broker"]
CMD ["start", "--host", "0.0.0.0", "--port", "42069"]
