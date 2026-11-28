# Phase 73.1 — Clean-code review findings: UI (`src/bin/lithe-ui/`)

Date: 2026-11-22. Read-only review of all 20 post-split UI modules (4,275
lines). Rubric: Beck's four rules, composed method, DRY, explicitness/YAGNI,
determinism, embedded-minded allocation, project naming conventions. Findings
are deduplicated and ordered by severity; every line number was verified against
the source.

Scope reviewed: `main.rs`, `setup.rs`, `layout.rs`, `util.rs`, `types.rs`,
`conversation.rs`, `input.rs`, `scheduler.rs`, `editor.rs`,
`agent/{mod, context,events}.rs`,
`panels/{mod,sessions,workspace,skills,tool_test, automations,scratchpad,events,header}.rs`.

## High severity

- **H1 — `conversation.rs:243–544` `message_list` is a ~300-line function.** It
  mixes paging header, summarize-preview, per-message card rendering (copy/
  retry, reasoning toggle, tool-call collapse, search highlight vs markdown
  renderer), scroll-to-target, deferred toggles, and the streaming spinner. Fix:
  extract `render_message_card`, `render_tool_calls`, `paging_header`; keep
  `message_list` as the orchestration loop.
- **H2 — `conversation.rs:40–49` + `input.rs:87–90`: per-frame full-conversation
  serialization.** `pending_turn_token_estimate` calls `conversation_messages()`
  (serde re-serialization + full token estimate) every frame while the draft is
  non-empty, bypassing the `cached_token_estimate_version` gate that
  `conversation_tokens` deliberately exists to enforce (regression of R14). Fix:
  reuse the cached token count and estimate only the draft delta when
  `messages_version` is unchanged.
- **H3 — `agent/events.rs:81–182` `drain_background` is a ~100-line function
  doing seven jobs** (agent events, pending sends, automations, summarize,
  scheduler refresh, workspace scan, periodic refresh). Fix: one private method
  per drain; the caller becomes a short ordered list.

## Medium severity

- **M1 — `agent/mod.rs:89–107` vs `agent/context.rs:35–52`: duplicated agent-run
  bootstrap** (channel/cancel/events setup) between `resume_agent` and
  `run_turn`. Extract `spawn_agent_run`.
- **M2 — `agent/mod.rs:84–88`, `agent/context.rs:30–34`, `agent/mod.rs:143–147`:
  `DEFAULT_MODEL → "any"` resolution copied three times.** Extract
  `effective_model()`; also a literal `"any"` sentinel in `input.rs:170,174`.
- **M3 — `conversation.rs:415–420,423–502`: per-frame markdown re-parse and
  search-range recomputation for every visible message.** Cache parsed blocks /
  ranges per message, invalidated by `mark_messages_changed` and query change.
- **M4 — `conversation.rs:630`: full `pending_list` clone each frame.** Iterate
  by reference; cancellation is already deferred via `to_cancel`.
- **M5 — `conversation.rs:608`: `HybridMap` iteration order for "Running tools"
  rows is unspecified → row order can change across frames/runs.** Sort by call
  id or use a Vec.
- **M6 — `scheduler.rs:238–246`: HashMap iteration order written to the config
  file on skill-override upsert → nondeterministic config block order.** Sort
  entries by name first.
- **M7 — `editor.rs:142–264` `file_editor` is a ~120-line function** mixing
  toolbar/title/save, the cursor-jump state machine, viewport sizing math, and
  per-frame selection extraction. Extract `apply_pending_scroll_jump` and
  `compute_editor_selection`.
- **M8 — `editor.rs:14`: directory re-read every frame in `show_tree`.** Cache
  entries per expanded dir, invalidated by mtime/version.
- **M9 — `input.rs:147–237` `status_footer` is a ~90-line function.** Split into
  footer snapshot / context usage / limiter / status line helpers.
- **M10 — `panels/automations.rs:140` and `panels/sessions.rs:111`: full Vec
  clone per frame to satisfy the borrow checker.** Iterate by index or use
  `std::mem::take` and reassign.
- **M11 — `panels/workspace.rs:7,37,70–71`: agent-state lock + deep clones
  (root, git-status map, pending-edits) every frame.** Cache per frame or
  borrow.
- **M12 — `panels/workspace.rs:12` + `panels/events.rs:86–129`: working set and
  event rows recomputed from the whole event log every frame.** Cache a snapshot
  updated when events are appended.
- **M13 — `panels/tool_test.rs:112–141` vs `161–200`: duplicated four-arm
  `FieldKind` match** (default extraction vs value collection). Extract
  `field_default` / `collect_field_value` helpers.
- **M14 — `panels/skills.rs:67–71` vs `panels/tool_test.rs:9–16`: registry
  tool-name collection copy-pasted** (and recomputed every frame). Add one
  `tool_names()` helper on `AgentState`.
- **M15 — `panels/events.rs:34–52` vs `97–129`: two parallel `AgentEvent` match
  hierarchies that must change in lockstep.** Give each variant one
  `summarize()` method used by both views.
- **M16 — `setup.rs:24,32,56–62,65`: config RwLock taken four times and
  `boot.state.0` spelled ~10 times in a ~170-line constructor.** Read
  config/state once; split constructor into named helpers (`build_skill_drafts`,
  `restore_ui_state`, `build_session_state`).
- **M17 — `layout.rs:49–92`: five verbatim left-panel render blocks** (Sessions,
  Workspace, Skills, Automations, Scratchpad). Extract one
  `left_panel(ui, panel, width, render)` helper.
- **M18 — `setup.rs:110` / `panels/sessions.rs:70`: `session_list_page` is
  initialized to the page size and used as a running visible count, not a page
  index.** Rename to `session_list_visible_count` (or fix the init to 0 if a
  page index was intended).
- **M19 — `main.rs:164–345`: `LitheApp` flat 180+ field struct; search,
  tool-test, pending, automation, timeline clusters are each mutated/read as a
  unit.** Group each cluster into a struct (`SearchState`, `ToolTestState`, …).
- **M20 — `setup.rs:4–15`: constructor takes six config scalars as positional
  args with `#[allow(clippy::too_many_arguments)]`.** Pass `&Config` (or a
  `UiConfig` snapshot) instead.

## Low severity

- **L1 — `editor.rs:70–73` vs `77–80`: identical open-file state write
  repeated** (and again at `open_file_at`). Extract `set_open_file`.
- **L2 — `conversation.rs:86–102` vs `681–695`: duplicated segment-cursor walk
  loop** (render-text-with-references vs search-highlight). Extract a shared
  `for_each_segment` helper.
- **L3 — `conversation.rs:437–439` vs `488–490`: duplicated wrap-layout setup.**
  Extract `wrapped_pane`.
- **L4 — `main.rs:128–143` vs `145–159`: two near-identical font-install
  loops.** Extract `install_fonts_from(iter, prefix, warn_missing)`.
- **L5 — `util.rs:56`: `truncate_chars` always allocates, even when already
  within max; `reasoning_summary` counts chars twice.** Return `Cow<str>`,
  early- return, count once.
- **L6 — `setup.rs:262–295`: background ticker does disk I/O every second
  unconditionally** (pending/automation load+save). Gate on mtime change.
- **L7 — Hardcoded absolute font paths in `main.rs:103–120` not configurable**
  (only `extra_fonts` is). Derive candidates from a configured font dir.
- **L8 — Magic defaults: `setup.rs:128` `send_later_delay: 1`, `types.rs:126`
  `interval_value: 1`, `setup.rs:263` `Duration::from_secs(1)`, `main.rs:76`
  `[900.0, 700.0]`.** Name them.
- **L9 — Magic UI literals across panels** (`sessions.rs:38,94`;
  `skills.rs:32, 40,46`; `tool_test.rs:48,55`; `automations.rs:26,35,188`;
  `scratchpad.rs:20`; `events.rs:152` 1s tick; `input.rs:182,189` 0.8/100.0;
  `conversation.rs:216` 180.0; `input.rs:65`/`editor.rs:219` 6.0/8.0). Group
  into named constants, move the event-panel 1s tick into config like
  `workspace_refresh_interval_secs`.
- **L10 — `input.rs:129,142` + `scheduler.rs:39`: datetime format literal
  triplicated.** One public constant.
- **L11 — `panels/tool_test.rs:36`: full `FormModel` clone every frame.** Mutate
  by index or defer via handlers.
- **L12 — `panels/header.rs:66–73`: `reasoning_effort` cloned every frame and
  derived twice.** Use `as_deref()` once.
- **L13 — `panels/events.rs:88,105,109` + `panels/workspace.rs:18`: repeated
  `(badge, color)` tuple clump.** Introduce `struct Badge { label, color }`.
- **L14 — `panels/automations.rs:165`: `automation.times[0]` indexing after a
  guard — brittle.** Use `.first()` and handle None.
- **L15 — `panels/automations.rs:157–173`: when both interval and explicit times
  are set, interval silently wins and times are never surfaced.** Disallow the
  combination in the UI or display both.
- **L16 — `panels/automations.rs:79–95`: O(n²) per-frame `metas` scan with an
  intermediate `ids` Vec.** Iterate `metas` directly.
- **L17 — `panels/tool_test.rs:26–34`: `tool_test_model_for` naming/hidden sync
  state.** Rename to `tool_test_model_loaded_for` or derive the invariant.
- **L18 — `agent/events.rs:169–181`: per-frame config RwLock acquisition for the
  workspace refresh interval.** Read once when a scan is due.
- **L19 — `panels/sessions.rs:34`: rename buffer cloned every frame while
  renaming.** Minor; share a TextEdit helper pattern.
- **L20 — `agent/context.rs:76`: magic `-1` invariant ("last message is the
  assistant placeholder") via `saturating_sub(1)`.** Extract a named helper so
  the invariant lives in one place.
- **L21 — `conversation.rs:21`: `serde_json::to_value(...).unwrap()` in a
  per-frame path.** `expect` with a message or make the conversion infallible.
- **L22 — `agent/mod.rs:124–133`: collect-then-mutate over
  `pending_tool_calls`** when `values_mut()` suffices.
- **L23 — `agent/mod.rs:74–79` vs `agent/context.rs:13–18`:
  assistant-placeholder `Message` literal duplicated.** Extract
  `push_assistant_placeholder`.
- **L24 — `agent/events.rs:6–60`: `poll_output_events` mixes chunk decode,
  `[DONE]` detection, `_lithe_agent` capture, delta accumulation.** Split into
  small named decoders.
- **L25 — `panels/sessions.rs:4–156` / `panels/automations.rs:4–197`: long panel
  functions; extract `render_session_list`, `render_global_search`,
  `render_config_view`, `render_automation_editor`.**
- **L26 — `main.rs:52`: `pub(crate) use {types::*, util::*}` wildcard globs
  obscure symbol origins.** Import specific items.
- **L27 — `setup.rs:180–184,206`: ad-hoc 4-tuple return from
  `bootstrap_session_store`.** Introduce a small named struct.
- **L28 — `conversation.rs:183`: `(String, String, Vec<String>)` session triple
  clump.** Small `SessionSearchInput` struct.

## Verified clean

No nondeterministic iteration issues beyond M5/M6. Constants in `util.rs` and
paging/viewport constants are well named. `drain_queue` uses
`VecDeque::pop_front` (deterministic). `render_reasoning_block` scopes ids per
message correctly.

## Disposition

- Phase 73.2: fix high-value items (H1–H3, then M-items) in small
  behavior-preserving commits, gated each.
- Phase 73.3: any remaining items become the backlog section in NEXT_STEPS.
