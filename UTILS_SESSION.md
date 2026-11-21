# UTILS_SESSION — Handoff for the lithe-utils worktree session

You are the Zed coding agent in the worktree at
`/home/tirine/Workspaces/LitheRs-utils`, branch `feat/lithe-utils`. This
session exists to build the embedded-friendly utils library (the "U-series"
plan). Read this file first, then `NEXT_STEPS.md`/`README.md`/`AGENTS.md`
for repo conventions.

## Current state (already done)

- U1 scaffold is in place and **uncommitted**:
  - `src/utils/mod.rs` — module root (docs only).
  - `src/utils/budgets.rs` — build-time budget manifest (proxy + ui consts)
    with `include!("../tests/unit/budgets.rs")` test stub.
  - `src/lib.rs` — added `pub mod utils;`.
  - `tests/unit/budgets.rs` — positivity + 16 KiB stack-footprint guardrail.
- Nothing has been compiled/verified yet. First `cargo` run in this worktree
  builds all deps from scratch (slow, one-time).
- `config.json` is gitignored and is **absent** from this worktree (it is an
  untracked local file in the main tree). Copy `config.example.json` →
  `config.json` only if you need to run a binary (`cargo run`); the test
  suites do not need it.

## The design (approved)

Goal: a utils library where the build declares a fixed set of stack-resident
objects; everything else lives on the heap. Implementation: dual-backed
containers with inline `[MaybeUninit<T>; N]` storage and a heap spill.

- **Config is Rust, not a build script**: `src/utils/budgets.rs` is the single
  source of truth for inline capacities. No `build.rs`, no JSON, no codegen.
  A cap of `0` means heap-only (alias resolves to the plain heap type).
- **Overflow policies**:
  - `Spill` (grow on heap past N): `HybridVec`, `HybridString`,
    `HybridDeque`, `HybridMap`.
  - `Fixed` (never grow; per-use `overwrite` vs `reject` mode): `RingBuffer`,
    `ObjectPool`, `FixedHeap`.
- **Use sites reference aliases/consts, never raw numbers.** Example:
  `type WindowEvents = HybridDeque<(u64, u64), budgets::proxy::LIMITER_WINDOW_EVENTS>;`
- **Limiter window events must be `HybridDeque`, not a fixed ring**: today's
  `VecDeque` grows under bursts; a fixed ring silently overwriting would
  corrupt rate-limit accounting. Ring is for genuinely bounded queues (UI
  queued sends, agent event buffer).
- **Runtime-exceeds-cap** is absorbed by spill; no config rejection. Existing
  `config.json` values keep working.
- **Unsafe is isolated** to the storage layer; public API mirrors std shapes.
  Verify with unit tests + Miri. Deterministic (spill decided by length only),
  no magic numbers, zero-cost when `N = 0` (no dead inline array), optional
  feature-gated `spill_stats` counters for profiling before optimizing.

### Budget → container mapping (decide at implementation)

| Budget | Container | Policy |
| --- | --- | --- |
| `LIMITER_WINDOW_EVENTS` | `HybridDeque<(u64, u64)>` | Spill |
| `LIMITER_WINDOWS` | `HybridVec<SlidingWindow>` | Spill (runtime count may exceed cap) |
| `SSE_REASSEMBLY_TAIL` | `RingBuffer<u8>` | Fixed (overwrite vs reject per use) |
| `PENDING_QUEUE` (ui) | `FixedDeque` / `RingBuffer` | Fixed (drop-oldest vs reject per use) |
| `SEARCH_RESULTS` (ui) | `HybridVec<usize>` | Spill |

## Container inventory (build in this order; YAGNI for the rest)

1. `HybridDeque` / `FixedDeque` (+ `HybridVec` / `FixedVec`) — U2
2. `RingBuffer` (fixed) — U3
3. Port concrete hot sites — U4: `src/proxy/limiter.rs`
   `SlidingWindow.events` (HybridDeque), window vectors, SSE reassembly tail,
   UI `queue`/`search_results`/`pending_tool_calls`.
4. `HybridMap`, `ObjectPool`, `FixedHeap`, `Arena`, `IntrusiveList` — only
   when profiling justifies (U5+).

## Repo orientation (this worktree mirrors main)

- `src/lib.rs` — crate root; modules: bootstrap, config, limiter, persist,
  proxy, reload, router, sigcache, utils.
- `src/main.rs` — HTTP proxy binary (axum); routes `/healthz`,
  `/openapi.json`, `/v1/models`, `/v1/admin/*`, `/v1/chat/completions`.
- `src/bin/lithe-ui.rs` — native egui GUI (runs proxy in-process).
- `src/proxy/` — core proxy; `limiter.rs` (top-level) has the sliding-window
  rate limiters (`SlidingWindow.events: VecDeque<(u64,u64)>`) — the flagship
  U2/U4 port target.
- `src/proxy/agent/` — agent engine (agent_loop, tools, registry, git_status,
  workspace_tree, mcp, skill, form).
- Tests: `tests/unit/*.rs` included via `include!` stubs in source; `include!`
  paths are relative to the source file's directory. Integration tests in
  `tests/integration/{main,mcp}.rs`.

## Verification gates (always)

- `cargo fmt --check` (nightly toolchain)
- `cargo clippy --all-targets -- -D warnings`
- `cargo test --all-targets`
- `cargo build --release`
- Smallest focused command covering the change first; full suite for phase
  gates. Never describe an unrun check as passing.

## Conventions

- Test-first (red → green → refactor). Unit tests in `tests/unit/`, included
  via stubs.
- Clean code (Beck): passes tests, reveals intention, no duplication, fewest
  elements. No speculative flexibility (YAGNI).
- Embedded mindset: fixed-size/stack allocation where size is known at compile
  time, minimal allocation, deterministic behavior, no busy-wait.
- No magic numbers; configurable values live in `budgets.rs` (compile-time) or
  `config.json` (runtime), not inline in code.
- Atomic commits per phase; include the Co-authored-by trailer.
- Scope tightly: this session only touches the utils work. The **main
  worktree** (`/home/tirine/Workspaces/LitheRs`, branch `main`) has another
  agent committing actively — do not modify it; sync later via git.

## Immediate next steps

1. Run the four gates once (first build is slow) to confirm the U1 scaffold
   compiles and the budget tests pass.
2. U2: implement `FixedDeque` + `HybridDeque` (storage layer, unsafe isolated)
   with tests, then `HybridVec`/`FixedVec`.
3. U3: `RingBuffer` (fixed, overwrite vs reject).
4. U4: port `SlidingWindow.events` and other hot sites; each port carries a
   regression test.
5. Tick the U-phase checkboxes in `NEXT_STEPS.md` as you go (append a "U-series"
   section if not present), keep commits atomic.

### Syncing with main

`main` is actively moving (another agent). When you finish a phase, commit on
`feat/lithe-utils`; do not push/merge into `main` yourself. To integrate later,
rebase or merge `main` into this branch and resolve conflicts — the other
agent's changes are in `src/proxy/*`, `src/bin/lithe-ui.rs`, docs, and tests,
so the `src/utils/` files are unlikely to collide.
