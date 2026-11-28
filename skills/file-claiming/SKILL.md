---
name: file-claiming
description: Protocol for advisory file claims in this workspace. Use when you plan to edit files, or when a claim blocks your edit, to claim and release files so concurrent agents do not edit the same file.
---

# File claiming

This workspace uses advisory file locks so concurrent agents do not edit the
same file at once. Claims are voluntary: nothing prevents writing without a
claim, so always claim before editing and release when done.

## 1. When to claim

- Claim a file before editing it (via `write_file` or any tool that changes
  it), and keep the claim until your edits are finished.
- Do not claim files you only read: reads never conflict.
- If `file_claim` (action `claim`) reports the path is already claimed by
  another agent, do not edit it. Post a note on the workspace board, pass
  `queue: true` to wait behind the holder, or use action `wait` to block until
  the path frees up.

## 2. Tools

- `file_claim` — one tool with an `action` field: `claim`, `release`, `list`,
  `queue`, or `wait`. Always pass `agent_id` (your identity) and `path` for
  claim/release/wait.
  - `claim` succeeds when the claim is granted or you already hold it. With
    `queue: true`, it enqueues you behind the current holder instead of
    failing.
  - `release` releases only your own claim; releasing someone else's claim is
    an error. When agents are queued, the head of the queue is promoted to
    holder automatically (the result names who inherited the claim).
  - `list` returns every current claim (path, owner, time). Use it to check
    who holds a file before asking about it.
  - `queue` returns every non-empty claim queue (path, waiting agents).
  - `wait` blocks until the path is claimable for you and claims it, or until
    `timeout_secs` (default 120) elapses. Pass `queue: true` to reserve your
    place behind the holder while waiting.
- Every successful `claim` or `release` result also appends the current claim
  list, so the agent always sees the post-update state without an extra call.

## 3. Agent identity

- Always pass your agent ID as `agent_id`. If a system message announces your
  agent ID, use exactly that value. There is no sensible default: claiming as
  the wrong identity makes the advisory lock meaningless.

## 4. Good practices

- Release a claim as soon as your edit is staged or applied, so a stale lock
  never blocks other agents.
- After a crash or stop, a claim may remain. `file_claim` (action `list`)
  reveals stale owners; if you are the only agent, claim the file again
  (claiming your own held path is idempotent) and release it to clean up.
- Prefer claiming whole files over directories; directory claims are legal
  but over-broad.
