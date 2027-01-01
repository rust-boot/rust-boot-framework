# ---------- build stage ----------
# Build context is the rust-boot workspace root: this sample depends on the
# framework crates by path.
FROM rust:1.100.1-bookworm AS build
WORKDIR /workspace

# rdkafka's `sasl` feature builds `sasl2-sys`, which needs libsasl2 headers and
# pkg-config on Linux (the workspace build host has no system libsasl2).
RUN apt-get update \
    && apt-get install -y --no-install-recommends libsasl2-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*

COPY . .
RUN cargo build --release -p sample-rust-boot

# ---------- runtime stage ----------
FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
       libsasl2-2 libsasl2-modules \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --home-dir /home/acme acme \
    && mkdir -p /data && chown -R acme:acme /data

WORKDIR /app
COPY --from=build /workspace/target/release/sample-rust-boot /app/sample-rust-boot
COPY examples/sample-rust-boot/application.yml /app/application.yml
# ADR-0030: the three mTLS path locators are read by rust-boot-secrets'
# FilesSource from /app/secrets (application.yml: secrets.files.root-path).
COPY examples/sample-rust-boot/secrets /app/secrets

# Configuration is read from /app; certificates are mounted at /app/certs and the
# SQLite file lives on the /data volume (see docker-compose.yml).
ENV APP_CONFIG_DIR=/app \
    RUST_BOOT_APP__SERVER__PORT=8080

USER acme
EXPOSE 8080

ENTRYPOINT ["/app/sample-rust-boot"]
