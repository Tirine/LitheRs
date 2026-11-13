---
name: coding-instructions
description: Baseline coding conventions for writing, editing, and reviewing code in this project. Use when changing or adding code.
---

# Coding instructions

Follow these conventions whenever you write or change code:

- Name variables and functions descriptively; prefer full words over
  abbreviations (except widely recognised acronyms such as HTTP, TCP, API).
- Use the language's standard style: `snake_case` for Rust variables and
  functions, `PascalCase` for types, `SCREAMING_SNAKE_CASE` for constants.
  When the language has no dominant standard, fall back to `camelCase` for
  variables and functions.
- Prefer compile-time-known sizes: if an array's size is known at compile time,
  use a fixed-size array rather than a dynamic list/Vec.
- Do not use magic numbers. Define named constants for any non-obvious value
  (+/-1 and other trivially obvious cases are exempt).
- Keep configurable values out of code: put them in the project's configuration
  file, grouped by type when the configuration grows large.
- Avoid needless allocation in hot or reusable paths; prefer stack buffers and
  precomputed tables until profiling justifies otherwise (YAGNI).
- Keep behavior deterministic where possible (e.g. seed RNG explicitly) so runs
  and tests are reproducible.
- Do not add speculative flexibility or unused abstractions (YAGNI); keep the
  initial implementation small.
- Scope each change tightly: fix the reported issue, add tests for it, and do
  not refactor unrelated code in the same change.
