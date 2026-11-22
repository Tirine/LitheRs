# Deploying lithe-proxy

`lithe-proxy` is a single binary. It reads a config file given as the first
command-line argument (defaults to `config.json` in the working directory). The
proxy binds the address from `listen_addr` and serves the OpenAI-compatible
`/v1/chat/completions`, `/v1/models`, admin, and health endpoints.

## Quick start

```sh
cp config.example.json config.json
# edit config.json: set listen_addr, upstream base_url/api_key, limits, admin_token
cargo build --release --bin lithe-proxy
./target/release/lithe-proxy config.json
```

Verify it is up:

```sh
curl http://127.0.0.1:31592/healthz
curl http://127.0.0.1:31592/v1/models
```

The admin dashboard/status endpoints (`/v1/admin/`, `/v1/admin/status`,
`/v1/admin/signatures`) and the Prometheus scrape endpoint (`/metrics`)
require the `Authorization: Bearer <admin_token>` header; they are disabled
when `admin_token` is unset. Point a Prometheus scraper at `/metrics` with
that bearer token; the text format is 0.0.4.

## Config-first behavior

The proxy does not extrapolate config from environment variables. Every tunable
lives in the config file (see `config.example.json` for the full annotated
schema). The config file is the source of truth for models, quotas, timeouts,
cooldowns, compaction, and feature flags.

### Hot-reload caveats

The config file is polled every 2 seconds (by mtime). On a successful re-parse
the active router and config are swapped live; a failed parse is logged and the
previous config keeps serving. Rate-limit windows are carried over across
reloads, so in-progress RPD/TPM budgets are not reset.

Two fields are **startup-only** and require a restart to change:

- `listen_addr` — the socket is already bound.
- `otel_exporter_otlp_endpoint` — the OpenTelemetry exporter is constructed once
  at startup (traces of request flows are exported via OTLP/HTTP when set).

## Building

The repo pins a nightly toolchain (`rust-toolchain.toml`). Native release build:

```sh
cargo build --release
```

This builds `lithe-proxy`, `lithe-ui` (egui desktop app), and
`mcp-echo-server`. To build only the server:

```sh
cargo build --release --bin lithe-proxy
```

Cross-compiling the server for linux aarch64 (the TLS stack is pure Rust, so
only a C cross-compiler is needed for `ring`/`aws-lc-sys`):

```sh
rustup target add aarch64-unknown-linux-gnu
sudo apt install gcc-aarch64-linux-gnu libc6-dev-arm64-cross
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
cargo build --release --target aarch64-unknown-linux-gnu --bin lithe-proxy
```

The `lithe-ui` binary links winit/glow; on Linux it needs X11/Wayland dev
packages (pkg-config, libxkbcommon-dev, libwayland-dev, libx11-dev,
libxrandr-dev, libxi-dev, libxcursor-dev, libgl1-mesa-dev, libegl1-mesa-dev).
It is built for the host platform rather than cross-compiled.

## systemd

Example unit (run as a dedicated user; state files are written under
`/var/lib/lithe`):

```ini
[Unit]
Description=Lithe LLM proxy
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=lithe
Group=lithe
WorkingDirectory=/var/lib/lithe
ExecStart=/usr/local/bin/lithe-proxy /etc/lithe/config.json
Restart=on-failure
RestartSec=2
Environment=RUST_LOG=lithe_rs=info,tower_http=warn
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/lithe

[Install]
WantedBy=multi-user.target
```

Point `limits_state_path` and `signatures_state_path` at writable paths under
`/var/lib/lithe` (e.g. `/var/lib/lithe/lithe-limits.state.json`). Because
reload is file-poll based, no `SIGHUP` handling exists; edit the config file and
the proxy picks the change up within ~2 seconds.

## Docker

A multi-stage distroless image is provided (server only):

```sh
docker build -t lithe-proxy .
docker run -d --name lithe-proxy \
  -p 31592:31592 \
  -v "$PWD/config.json:/etc/lithe/config.json:ro" \
  -v lithe-data:/data \
  lithe-proxy
```

The image runs as a non-root user with working directory `/data`; mount a
volume there for the persisted limiter/signature state files. The config file is
mounted read-only at `/etc/lithe/config.json` (the default command line). Use
`docker-compose.example.yml` for a ready-made compose file:

```sh
docker compose -f docker-compose.example.yml up -d
```

## Logging

Filter with `RUST_LOG`; the default is `lithe_rs=info,tower_http=warn`.
Examples:

```sh
RUST_LOG=lithe_rs=debug ./target/release/lithe-proxy config.json   # verbose
RUST_LOG=warn ./target/release/lithe-proxy config.json                # quiet
```

State persistence and graceful shutdown drain in-flight SSE streams within
`shutdown_grace_secs` before flushing limiter/signature state and OTel spans on
exit.
