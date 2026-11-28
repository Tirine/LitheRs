# UTILS_SESSION — Handoff for the lithe-utils worktree session

You are the Zed coding agent in the worktree at
`/home/tirine/Workspaces/LitheRs-utils`, branch `feat/lithe-utils`. This session
exists to build the embedded-friendly utils library (the "U-series" plan).

## Current state (U1–U6 completed)

- U1–U3: Scaffold, `HybridDeque`, `HybridVec`, `RingBuffer` implemented and
  verified.
- U4: `src/limiter.rs` ported to `HybridDeque` and `HybridVec`; UI `queue` →
  `HybridDeque`, `search_results` → `HybridVec`.
- U5: `HybridMap`/`FixedMap` implemented; ported UI `pending_tool_calls` to
  `HybridMap`.
- U6: `FixedHeap`, `ObjectPool`, `Arena`, `IntrusiveList` implemented.
- U-series review follow-ups (F1–F8) addressed; see `NEXT_STEPS.md` → "U-series
  review follow-ups".
- Verification: all four gates pass (`fmt`, `clippy`, `test`,
  `build --release`); Miri clean scoped to the utils lib.

## Design notes

Hybrid containers (`HybridVec`/`HybridDeque`/`HybridMap`) always carry their
inline `[MaybeUninit<T>; N]` storage, even after spilling to the heap. Struct
size is fixed by `N` and independent of state; only `N == 0` shrinks the struct.
Reclaiming the inline array after a spill would need a union/boxed
representation and is intentionally out of scope (YAGNI). Spill growth is
configurable via `budgets::SPILL_GROWTH_PERCENT`.

## U-series plan (status: all planned phases complete)

- [x] U1 — Scaffold & Budget Manifest.
- [x] U2 — `HybridDeque`/`FixedDeque`, `HybridVec`/`FixedVec`.
- [x] U3 — `RingBuffer` (fixed, overwrite/reject modes).
- [x] U4 — Port `SlidingWindow` (rate limiter).
- [x] U5 — `HybridMap`/`FixedMap` (dual-backed map).
- [x] U6 — `FixedHeap`, `ObjectPool`, `Arena`, `IntrusiveList`.
