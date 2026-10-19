FROM node:24-bookworm-slim AS provider-web

WORKDIR /web
COPY apps/provider/web/package*.json ./
RUN npm ci
COPY apps/provider/web/ ./
RUN npm run build

FROM rust:1.99.0-bookworm AS builder

WORKDIR /build
COPY . .
RUN cargo build --release --locked -p broker

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home broker

COPY --from=builder /build/target/release/broker /usr/local/bin/broker

COPY --from=provider-web /web/dist /opt/bbcc/provider
ENV BROKER_PROVIDER_ROOT=/opt/bbcc/provider

USER broker
EXPOSE 42069

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl --fail --silent http://127.0.0.1:42069/health || exit 1

ENTRYPOINT ["broker"]
CMD ["start", "--host", "0.0.0.0", "--port", "42069"]
