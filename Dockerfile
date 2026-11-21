# syntax=docker/dockerfile:1
#
# Multi-stage, distroless image for the lithe-proxy server. Only the proxy
# binary is packaged; the egui UI is a desktop app and is not containerized.

FROM rust:nightly-bookworm AS builder
WORKDIR /app
COPY . .
RUN cargo build --release --bin lithe-proxy

FROM gcr.io/distroless/cc-debian12
WORKDIR /data
COPY --from=builder /app/target/release/lithe-proxy /usr/local/bin/lithe-proxy
EXPOSE 31592
USER nonroot
ENTRYPOINT ["lithe-proxy"]
CMD ["/etc/lithe/config.json"]
