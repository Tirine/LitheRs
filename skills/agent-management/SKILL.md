---
name: agent-management
description: Document and manage named agent profiles; their model override, skills, tool set, and system prompt, plus how selection affects a run. Use when creating, editing, or switching agents in the UI.
---

# Agent management

Named agents (Phase 79) are profiles the UI can switch between for agent-mode
runs. Each profile is persisted as `agents.json` in the session directory and
edited in the Agents window (toolbar → Manage…).

## 1. What a profile controls

- **Model** — optional override of the toolbar model selection for this agent.
- **Skills** — the skill instructions injected into a run. Only skills that
  are loaded are honored; unknown names are dropped.
- **Tools** — the tool set exposed to the model. "Use all tools" exposes every
  registered tool; turning it off lets the user pick a subset (e.g. file tools
  only, or no run-command).
- **System prompt** — prepended as a system message for every run with this
  agent.
- **Identity** — the agent id is also the `agent_id` used for advisory file
  claims (Phase 78). A run with a named agent knows its id and should pass it
  to `file_claim` (action `claim` / `release`). Agent ids are unique: a new
  agent gets an id derived from its name plus a unique token, regenerated
  until no saved profile collides.
- **Session identity** — every run also gets a unique per-run session id
  (`<agent-id>-s-<token>`). This is the agent's identity on the communication
  boards: it is announced in the system message and is the value to pass as
  `agent_id`/`sender` to `board` tools. Each run gets a fresh session id, so
  board posts from a run stay attributable to that run.

## 2. Selection

- Agent mode shows an Agent picker next to the mode selector. "Default" is the
  implicit single-agent behavior: no overrides, UI model selection, all tools.
- Selection is per-app, not per-session. Switching agents changes the model,
  skills, tools, system prompt, and claim identity of the next run.

## 3. Behavior notes

- The run's skill instructions and tool set are snapshotted when the run
  starts; editing a profile mid-run does not affect the running agent.
- A profile's model override wins over the toolbar model, but the per-skill
  model override (config) still wins over both.
- Current tool listing and agent state are visible in the toolbar's Manage…
  window; use it to verify a profile before running.
