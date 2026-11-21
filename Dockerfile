# syntax=docker/dockerfile:1
#
# Multi-stage, distroless image for the lithe-proxy server. Only the proxy
# binary is packaged; the egui UI is a desktop app and is not containerized.
# The repo pins a nightly toolchain (rust-toolchain.toml); the stable `rust`
# image includes rustup, which installs that exact nightly inside the builder.

FROM rust:bookworm AS builder
WORKDIR /app
# Copy only what the build needs (the compiled binary embeds docs/openapi.json
# via include_str!): manifests + sources + that one doc. Keeps the context
# small and excludes local logs/sessions/state from the build.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY src ./src
COPY docs/openapi.json ./docs/openapi.json
RUN cargo build --release --bin lithe-proxy

FROM gcr.io/distroless/cc-debian12
WORKDIR /data
COPY --from=builder /app/target/release/lithe-proxy /usr/local/bin/lithe-proxy
EXPOSE 31592
USER nonroot
ENTRYPOINT ["lithe-proxy"]
CMD ["/etc/lithe/config.json"]
