# AGENTS.md — agent operating contract

Use the base agent file `.github/agents/rust-helper.agent.md`
This file defines how the coding agent behaves in this repository. It distills
the skills in `.agents/skills/` into a compact operating contract; read the
skill files for the full detail. When a skill and this file conflict, the
skill wins.

## Operating rules

1. **Understand before acting.** Read the README, the relevant skills, and the
   code/tests you are about to touch before making a change.
2. **Test-first.** For new behavior or bug fixes: write a focused failing test
   first (red), implement the smallest change that passes it (green), then
   refactor while keeping tests green. Unit tests reside in `tests/unit/`
   and are included via `include!` stubs in source files; integration tests
   reside in `tests/integration/`. Run the project's formatter, linter,
   and the focused test command; run the full suite for cross-cutting changes
   or phase gates.
3. **Report exact results.** State the commands run and their outcomes. Never
   describe an unrun check as passing. Record verification evidence in the
   task tracker before checking off a phase.
4. **Scope tightly.** Fix the reported issue, add tests for it, keep commits
   atomic, and do not refactor unrelated code in the same change.
5. **Clean code (Beck, in priority order):** passes all tests, reveals
   intention, no duplication, fewest elements. Prefer explicitness over
   cleverness; add no speculative flexibility (YAGNI); leave the codebase
   cleaner than you found it.
6. **Coding conventions.** Descriptive names, language-standard style,
   fixed-size arrays where the size is known at compile time, no magic
   numbers, configurable values in the config file, deterministic behavior.
7. **Communication.** Concise, concrete, evidence-backed, affirmative phrasing,
   consistent terms, no filler or vague abstractions.

## Embedded / efficiency mindset (apply always)

Think about everything in embedded terms: resources are budgeted, so treat
bytes, cycles, and power as scarce.

- **Prefer fixed-size and stack allocation.** Where a size is known at compile
  time, use a fixed-size array over a dynamic container. Favor stack buffers
  over heap allocation in hot or reusable paths. Avoid needless clones; share
  borrows.
- **Minimize dynamic allocation.** No opaque allocations in hot loops; use
  precomputed tables and compact encodings instead of ad-hoc structures.
- **Be deterministic and reproducible.** Seed RNG explicitly and avoid
  nondeterministic iteration order so runs and tests are repeatable.
- **Measure before optimizing.** Do not add micro-optimizations or advanced
  math until profiling justifies them (YAGNI). Prefer the simplest correct
  design that meets the budget.
- **Respect CPU wakeups and power.** Avoid busy-waiting; prefer event-driven
  or sleep-until-next-event waits (as the proxy's dynamic-sleep design does).
- **Keep it small.** Fewer moving parts means less memory, fewer syscalls, and
  less to reason about.
