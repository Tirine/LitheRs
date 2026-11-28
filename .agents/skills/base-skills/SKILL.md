---
name: base-skills
description: Base skill for writing, reviewing, and refactoring code according to project principles.
---

# Base skills

Read the project's README (and `AGENTS.md`, if one exists) to understand the
project before working on it.
Read all the skills in `.agents/skills/` before claiming a task. The base skills are:

- clean-code: Clean-code standards for this project. Builds on the user-level `coding-instructions` skill (Fowler clean-code standards); keeps project-specific rules. Use when writing, reviewing, or refactoring code.
- coding-instructions: Baseline coding conventions for this project. Use when changing or adding code.
- file-edit-workflow: General workflow for inspecting, editing, and verifying files across software projects. Use when changing or adding code.

Skills for the lithe-ui agent (communication-instructions, file-claiming,
agent-management) live in `skills/` at the repo root and are loaded by the UI,
not by the coding agent.
