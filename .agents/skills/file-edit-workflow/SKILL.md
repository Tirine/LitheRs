---
name: file-edit-workflow
description: General workflow for inspecting, editing, and verifying files across software projects. Use when changing or adding code.
---

# File-edit and verification workflow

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
reporting completion. For any script that writes files:

- Assert the expected match count before replace-style writes.
- Check and report the script's actual exit status.
- Print a unique completion sentinel, such as `PY_OK`.
- Read back the changed region or inspect `git diff -- <paths>` in the same
  command.

## 4. Use the project toolchains

- Use the toolchain the project already configures (e.g. `rust-toolchain.toml`,
  `.nvmrc`, CI config) rather than installing or switching tools ad hoc. Run
  the project's formatter, linter, and tests from the workspace root.
- Use an explicit timeout duration in shell commands. Do not rely on an
  undefined variable such as `$time_s`.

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

## 6. Review before reporting

- When asked to review code, look for correctness, edge cases, maintainability,
  readability, and missing regression coverage.
- Include useful nitpicks: small, concrete suggestions that make the code
  clearer or more consistent are welcome even when they are not defects. Label
  blockers and defects separately from non-blocking improvements so severity
  stays clear.

## 7. Report exact results

Before concluding, confirm the intended files changed. Report the commands run
and their results, including any skipped or blocked checks. Do not describe an
unrun check as passing. When closing a planned task, record this evidence in the
task tracker (e.g. `NEXT_STEPS.md`) before checking off its box.

## 8. Concurrency note

For concurrent sessions, agree on which files each session claims up front and
keep edits scoped to those files. Read-only reviews need no claim; applying
changes does. Coordinate shared Git operations separately and never take
another session's claim based on its age.
