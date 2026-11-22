---
name: file-edit-workflow
description: General workflow for inspecting, editing, and verifying files across software projects. Use when changing or adding code.
---

# File-edit and verification workflow

This builds on the user-level `file-edit-workflow` skill
(`~/.agents/skills/file-edit-workflow/SKILL.md`): apply the user-level rules
first, then the project-specific rules below.

## 1. Inspect before editing

- Read the relevant implementation, tests, and project guidance before making a change.
- Check the working tree (`git status`) so you do not clobber existing or
  in-progress edits; keep edits scoped to what the task needs.
- When editing files under `.agents/skills/`, keep the frontmatter `name:`
  kebab-case (lowercase, hyphens) and avoid non-ASCII characters inside YAML
  values; some skill loaders silently ignore files that violate these
  constraints.

## 2. Write a failing test first (TDD)

For new behavior or bug fixes, follow red/green/refactor:

- Red: write a focused, spec-driven test first and run it with the project's
  test command to see it fail for the intended reason before implementing.
- Green: implement the smallest change that passes the test.
- Refactor: clean up while keeping the relevant tests passing.
- Report the failing and passing test commands/results in peer-review requests.
  If tests cannot run, report the blocker and do not claim the TDD cycle
  completed.

## 3. Verify scripted edits

Shell-script edits have occasionally completed without the shell wrapper
reporting completion. For any script that writes files, print a unique
completion sentinel (e.g. `PY_OK`) and inspect `git diff -- <paths>` in the
same command.

## 4. Use the project toolchains

- Use the toolchain the project already configures (e.g. `rust-toolchain.toml`,
  `.nvmrc`, CI config) rather than installing or switching tools ad hoc. Run
  the project's formatter, linter, and tests from the workspace root.

## 5. Run checks for the changed area

- Run the formatter check on changed files, then the focused test command for
  the touched area. Run the full test suite for cross-cutting changes or when
  closing a phase that requires it.
- If a broad test run fails, rerun the failing test(s) or smallest relevant
  target first, then use those targeted tests while diagnosing. Avoid repeating
  the full suite for each debugging iteration; after the fix, run the focused
  regression tests and run the full suite once only when the change is
  cross-cutting or a phase gate requires it.
- For documentation-only changes, inspect the rendered text and links and run
  `git diff --check`; code tests are not needed.

## 6. Record gate evidence

When closing a planned task, record verification evidence in the task tracker
(e.g. `NEXT_STEPS.md`) before checking off its box.

## 7. Concurrency note

For concurrent sessions, agree on which files each session claims up front and
keep edits scoped to those files. Read-only reviews need no claim; applying
changes does. Coordinate shared Git operations separately and never take
another session's claim based on its age.
