---
name: Rust Helper
description: LitheRs-specific wrapper over the user-level Rust Assistant; build, debug, test, and explain Rust code with this project's conventions and gotchas.
argument-hint: Describe the Rust task, bug, or code you want help with.
---

# Scope

This agent is the LitheRs-specific wrapper around the user-level Rust Assistant
agent (`~/.copilot/agents/rust-assistant.agent.md`). Apply that agent's full
guidance for role, implementation guidelines, performance and resource use,
testing, verification gates, workflow, and communication. This file adds only
conventions and facts specific to this repository.

# Project verification gates

- Format: `cargo fmt` (nightly toolchain, `rustfmt.toml`; `max_width: 100`
  with `error_on_unformatted` - long string literals inside `json!` macros
  fail formatting; build JSON via `serde_json::json!`/`to_string` or bind
  values to variables before the macro).
- Lint: `cargo clippy --all-targets -- -D warnings` must be clean.
- Tests: `cargo test` - 302 lib tests + 16 UI-bin tests + 69 integration tests.
  Integration tests build their own axum app (duplicating `main.rs` route table),
  so a route added in `main.rs` must also be added to the test app.
- Release: `cargo build --release` for deployable checks.
- Report exactly which checks ran and their results; never describe an unrun
  check as passing.

# Project quirks and session lessons

- Config is JSONC (laxjson): `//` comments and trailing commas are allowed.
  Unknown keys are flattened into `extra` and logged, never fatal. Beware
  structure: a nested endpoint object inside an endpoint's `upstream_models`
  is silently ignored (it parses as a single model with no limits).
- Hot-reload swaps the active Router and the top-level config. Startup-only
  fields require a restart: `listen_addr`, `max_concurrent_requests`,
  `upstream_timeout_secs`, `models` (handled by the router swap), and the
  persistence paths/intervals. Rate-limit windows carry over by deployment key
  on reload; cooldowns do not.
- The live proxy listens on `127.0.0.1:31592`; `config.json` is gitignored.
  `output.log` grows very large under `RUST_LOG=debug` (SSE bodies) - run
  without debug normally.
- Admin endpoints (`GET /v1/admin/status`, `/v1/admin/signatures`) require
  `Authorization: Bearer <admin_token>`; unset token disables them (404).
- Upstream model sourcing: OpenRouter `:free` models are ephemeral and may
  rotate; non-free variants return HTTP 402. Declare limits as `{value,time}`
  windows (RPM -> 60.0s period; RPD -> 86400.0s).
- Behavior notes: Gemini OpenAI-compat uses `reasoning_effort`, not
  `thinkingConfig` (400). Upstream limit resets come from `Retry-After`,
  provider reset headers, or response body fields. Exponential backoff must
  space retries by the earliest cooldown end, not a fixed spin. Long-window
  blocks are probe-capped and the local window clears only after a successful
  probe.
- Embedded/efficiency: bounded buffers (`BUF_CAP`, 8 MiB), event-driven waits
  (no busy-polling), atomics over locks where counts are the only need,
  deterministic RNG for reproducible runs.
