# NEW_AGENTS — Handoff brief for a new conversation in Lithe UI

You are a coding agent running inside **Lithe UI**, a native egui GUI for the
LitheRs Rust LLM proxy. The user opens you in this UI to work on the repo.
This file is the handoff summary for a fresh conversation: read it first.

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

- Phases 1–55 are implemented and committed, gates green: 256 lib tests + 64
  integration tests pass; `cargo fmt` and clippy `-D warnings` clean; release
  build OK. A few **manual smoke** checkboxes remain in the tail phases (e.g.
  54.1.2, 55.3, 52.4.2) — they need the user to run the UI and confirm.
- Phases 56 (conversation tool-call display, collapse, paging) and later are
  **planned** in `NEXT_STEPS.md`, not started. Don't implement them unless the
  user asks.
- Working tree may have uncommitted changes to `NEXT_STEPS.md`; don't overwrite
  it, commit it if you touch it.

## Your tool boundary (important)

- You currently have five tools, all anchored to the workspace root:
  `read_file`, `write_file`, `list_dir`, `search`, and `run_command`.
  Absolute paths and `..` escapes are rejected.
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

- `src/main.rs` — HTTP proxy binary (axum).
- `src/bin/lithe-ui.rs` — native GUI; runs the proxy in-process (no HTTP hop).
- `src/proxy/` — core proxy: `mod.rs`, `chat_session.rs`, `forward.rs`,
  `sse.rs`, `limits.rs`, `reserve.rs`, `sample.rs`, `admin.rs`, `compaction.rs`.
- `src/proxy/agent/` — agent engine:
  - `agent_loop.rs` — Observe→Think→Act loop.
  - `tool.rs` — `Tool` trait + OpenAI tool-call parse.
  - `registry.rs` — `ToolRegistry` / `AgentState`.
  - `file_tools.rs` — read/write implementations.
- `src/router.rs` — model cycling.
- `src/limiter.rs` — RPT/TPT windows.
- `src/config.rs` — Config load/validate.
- Tests: unit tests live in source `#[cfg(test)]` modules; integration tests in
  `tests/integration/main.rs`.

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
2. Read `README.md` and `AGENTS.md`.
3. Ask the user which phase to start and confirm the workspace root.
