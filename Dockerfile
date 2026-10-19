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

USER broker
EXPOSE 42069

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl --fail --silent http://127.0.0.1:42069/health || exit 1

ENTRYPOINT ["broker"]
CMD ["start", "--host", "0.0.0.0", "--port", "42069"]
