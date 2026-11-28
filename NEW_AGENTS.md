# NEW_AGENTS — Handoff brief for a new conversation in Lithe UI

You are a coding agent running inside **Lithe UI**, a native egui GUI for the
LitheRs Rust LLM proxy. The user opens you in this UI to work on the repo. This
file is the handoff summary for a fresh conversation: read it first.

## Repository

- Root: `/home/tirine/Workspaces/LitheRs` (git repo root; also the workspace
  root your file tools anchor to).
- `README.md` — project overview and Agent-mode docs.
- `AGENTS.md` — operating contract, skills in `.agents/skills/`.
- `NEXT_STEPS.md` — phase tracker; current source of truth for planned work.
- `Cargo.toml` — dependencies + binaries.
- `config.json` — runtime config (laxjson: JSON with `//` comments),
  hot-reloaded on change.

## State

- Phases 1–66.2 are implemented and committed, gates green: 302 lib tests + 16
  UI-bin tests + 69 integration tests pass; `cargo fmt` and clippy `-D warnings`
  clean; release build OK. Manual-smoke checkboxes remain open in the tail
  phases (56.5.2, 57.7.2, 58.4.2, 59.3.2, 61.5.2, 61.6, 61.8) — they need the
  user to run the UI and confirm.
- Phase 66.3 (review-before-apply) and Phases 67–71 are **planned** in
  `NEXT_STEPS.md`, not started. The 2026-11-21 review follow-ups (R1–R19) are
  complete. Don't start planned work unless the user asks.
- `NEXT_STEPS.md` is the source of truth for phase state; if you edit it, commit
  it. Working tree is currently clean.

## Your tool boundary (important)

- This handoff targets the **Lithe UI host**, where your tools are the five
  workspace-anchored operations below. When you run inside **Zed** instead, your
  full toolset applies (file tools, terminal, search, git) and the operating
  contract in `AGENTS.md` governs.
- In the Lithe UI host you currently have exactly five tools, all anchored to
  the workspace root: `read_file`, `write_file`, `list_dir`, `search`, and
  `run_command`. Absolute paths and `..` escapes are rejected.
- `run_command` is scoped by the `allowed_run_commands` config allowlist
  (first-token match; empty list denies all; missing config denies all until the
  proxy is restarted — the allowlist is bound at tool construction).
- You have **no terminal, no search across the repo via shell, no network, no
  git tools** in the UI beyond the five tools. You cannot edit `config.json`
  yourself (only via the UI's config view).
- To verify or run anything, ask the user to run the command and paste output
  back.
- Workspace root = the directory `lithe-ui` was launched from (not necessarily
  the repo root). Confirm with the user if unsure.

## Architecture (for orientation)

- `src/lib.rs` — crate root publishing `bootstrap`, `config`, `limiter`,
  `persist`, `proxy`, `reload`, `router`, `sigcache`.
- `src/main.rs` — HTTP proxy binary (axum); routes `/healthz`, `/openapi.json`,
  `/v1/models`, `/v1/admin/`, `/v1/admin/status`, `/v1/admin/signatures`,
  `/v1/chat/completions`. OTel (OTLP/HTTP) when `otel_exporter_otlp_endpoint` is
  set; graceful shutdown drains then flushes limiter/signature state.
- `src/bin/lithe-ui.rs` — native GUI (eframe/egui 0.37); runs the proxy
  in-process (no HTTP hop). `src/bin/mcp-echo-server.rs` — MCP echo test server.
- `src/proxy/` — core proxy: `mod.rs`, `chat_session.rs`, `forward.rs`,
  `sse.rs`, `limits.rs`, `reserve.rs`, `sample.rs`, `admin.rs`, `compaction.rs`,
  `validate.rs`, `retry.rs`, `delta.rs`, `delay.rs`, `metrics.rs`, `openapi.rs`,
  `status.rs`, plus UI-facing modules (`tools`, `session_store`, `paging`,
  `panels`, `search`, `scheduler`, `automation`, `config_view`, `config_edit`,
  `ui_state`).
- `src/proxy/agent/` — agent engine: `agent_loop.rs` (Observe→Think→Act),
  `tool.rs` (`Tool` trait + OpenAI tool-call parse), `registry.rs`
  (`ToolRegistry` / `AgentState`), `file_tools.rs`, `git_status.rs`,
  `workspace_tree.rs`, `events.rs`, `native_tools.rs`, `mcp.rs`, `skill.rs`,
  `form.rs`.
- `src/router.rs` — resource pools, model cycling, mix-mode steering,
  compactors.
- `src/limiter.rs` — RPT/TPT sliding windows; quota groups.
- `src/config.rs` — Config load/validate + startup warnings.
- Tests: unit tests live in source `#[cfg(test)]` modules (with `include!` stubs
  under `tests/unit/`, including UI harness tests); integration tests in
  `tests/integration/{main,mcp}.rs`.

## Conventions (from AGENTS.md and .agents/skills/)

- TDD: write a failing test first, then implement; keep tests green.
- Clean code: Beck's four rules (passes tests, reveals intention, no
  duplication, fewest elements); no speculative flexibility (YAGNI).
- Embedded mindset: prefer fixed-size arrays / stack buffers, minimal
  allocation, deterministic behavior (seed RNG, no busy-wait — event-driven /
  sleep-until).
- No magic numbers; configurable values go in `config.json`, not code.
- Atomic commits per phase; include the Co-authored-by trailer.
- Scope tightly: fix the reported issue, add tests for it, don't refactor
  unrelated code.

## Verification gates

- `cargo fmt --check` (nightly toolchain)
- `cargo clippy --all-targets -- -D warnings`
- `cargo test --all-targets`
- `cargo build --release`
- Run the smallest command covering the change; escalate only if targeted
  results require it.

## First actions

1. Read `NEXT_STEPS.md` to confirm the current phase and its checkbox tasks.
1. Read `README.md` and `AGENTS.md`.
1. Ask the user which phase to start and confirm the workspace root.
