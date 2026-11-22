---
name: coding-instructions
description: Baseline coding conventions for writing, editing, and reviewing code in this project. Use when changing or adding code.
---

# Coding instructions

These conventions build on the user-level `coding-instructions` skill (`~/.agents/skills/coding-instructions/SKILL.md`) : apply the
user-level rules first, then the project-specific rules below. Where they
differ, the more specific project rule wins.

The user level already covers naming (descriptive names, full words, standard
language cases), TDD (test-first for behavior changes), avoiding duplicated
code (refactor to reusable functions), fixed-size arrays where sizes are known
at compile time, no magic numbers (named constants), and keeping configurable
values out of code. This file adds only what is specific to this repository:

- Avoid needless allocation in hot or reusable paths; prefer stack buffers and
  precomputed tables until profiling justifies otherwise (YAGNI).
- Keep behavior deterministic where possible (e.g. seed RNG explicitly) so runs
  and tests are reproducible.
- Do not add speculative flexibility or unused abstractions (YAGNI); keep the
  initial implementation small.
- Scope each change tightly: fix the reported issue, add tests for it, and do
  not refactor unrelated code in the same change.
- Interactive rows whose trailing controls must stay reachable (side-panel
  form rows, toolbars, footers, list rows with action buttons) use
  `ui.horizontal_wrapped`; plain `ui.horizontal` is only for short, fixed-width
  control clusters that cannot overflow their container.
