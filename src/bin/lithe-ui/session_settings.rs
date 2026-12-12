//! Per-session UI settings snapshot: capture, sanitize, apply.
//!
//! Sessions carry their own configuration (mode, model, reasoning effort,
//! selected agent, active skills, scratchpad-in-context) so switching sessions
//! restores each conversation's setup. The global `ui_state.json` remains the
//! fallback default for sessions that were never customized.
//!
//! Automations are intentionally global: they are time-based scheduled runs,
//! not conversation state, and live in their own file.

use crate::*;

/// Snapshot the current toolbar/panel selections into a `SessionSettings`.
pub(crate) fn capture_session_settings(
    mode: &Mode,
    model: &str,
    reasoning_effort: &Option<String>,
    selected_agent: &Option<String>,
    active_skills: &[String],
    include_scratchpad_in_context: bool,
    session_tools: &Option<Vec<String>>,
) -> SessionSettings {
    SessionSettings {
        mode:                          Some(
            match mode {
                Mode::Agent => "agent",
                Mode::Chat => "chat",
            }
            .to_string(),
        ),
        model:                         Some(model.to_string()),
        reasoning_effort:              reasoning_effort.clone(),
        selected_agent:                selected_agent.clone(),
        active_skills:                 active_skills.to_vec(),
        include_scratchpad_in_context: Some(include_scratchpad_in_context),
        tools:                         session_tools.clone(),
    }
}

/// Drop stored values that no longer exist: stale model ids, removed agents,
/// invalid effort levels, unknown skills, unknown tools. The remainder keeps
/// the session's choices intact while the rest falls back to global defaults.
pub(crate) fn sanitize_session_settings(
    settings: SessionSettings,
    models: &[String],
    agents: &[AgentDefinition],
    skill_names: &[String],
    tool_names: &[String],
) -> SessionSettings {
    SessionSettings {
        mode:                          settings.mode.filter(|m| m == "chat" || m == "agent"),
        model:                         settings.model.filter(|m| models.iter().any(|x| x == m)),
        reasoning_effort:              settings
            .reasoning_effort
            .filter(|e| ui_state::is_valid_reasoning_effort(e)),
        selected_agent:                settings
            .selected_agent
            .filter(|id| agents.iter().any(|a| &a.id == id)),
        active_skills:                 settings
            .active_skills
            .into_iter()
            .filter(|n| skill_names.iter().any(|s| s == n))
            .collect(),
        include_scratchpad_in_context: settings.include_scratchpad_in_context,
        tools:                         settings.tools.map(|list| {
            list.into_iter()
                .filter(|t| tool_names.iter().any(|known| known == t))
                .collect()
        }),
    }
}

impl LitheApp {
    /// Replace current toolbar/panel state with a session's stored snapshot.
    /// Stale values (models/agents/skills that no longer exist) fall back to
    /// the current global defaults.
    pub(crate) fn apply_session_settings(&mut self, settings: SessionSettings) {
        let skill_names: Vec<String> = self.skills.iter().map(|s| s.name().to_string()).collect();
        let tool_names = self.tool_names();
        let settings = sanitize_session_settings(
            settings,
            &self.models,
            &self.agents,
            &skill_names,
            &tool_names,
        );
        if settings.mode.as_deref() == Some("agent") {
            self.mode = Mode::Agent;
        } else if settings.mode.is_some() {
            self.mode = Mode::Chat;
        }
        if let Some(model) = settings.model {
            self.model = model;
        }
        self.reasoning_effort = settings.reasoning_effort;
        self.selected_agent = settings.selected_agent;
        self.session_tools = settings.tools;
        if let Some(include) = settings.include_scratchpad_in_context {
            self.include_scratchpad_in_context = include;
        }
        let mut agent_state = self.agent_state.lock().unwrap();
        for name in agent_state.active_skills().to_vec() {
            agent_state.deactivate_skill(&name);
        }
        for name in settings.active_skills {
            agent_state.activate_skill(name);
        }
        // The shared registry stays full; `session_tools` is applied per-run
        // from the cloned state in `spawn_agent_run`. Restricting it here would
        // shrink it irreversibly across session switches.
    }

    /// Store the current toolbar/panel state on the current session.
    pub(crate) fn persist_session_settings(&self) {
        let Some(id) = &self.current_session_id else {
            return;
        };
        let active_skills = self.agent_state.lock().unwrap().active_skills().to_vec();
        let settings = capture_session_settings(
            &self.mode,
            &self.model,
            &self.reasoning_effort,
            &self.selected_agent,
            &active_skills,
            self.include_scratchpad_in_context,
            &self.session_tools,
        );
        log_io_error(
            "save_session_settings",
            self.store.save_settings(id, &settings),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str) -> AgentDefinition {
        AgentDefinition {
            id:            id.to_string(),
            name:          id.to_string(),
            model:         None,
            skills:        Vec::new(),
            tools:         None,
            system_prompt: None,
        }
    }

    #[test]
    fn capture_maps_current_selections_to_snapshot() {
        let settings = capture_session_settings(
            &Mode::Agent,
            "mercury-3",
            &Some("high".to_string()),
            &Some("builder-1".to_string()),
            &["clean-code".to_string()],
            true,
            &Some(vec!["read_file".to_string()]),
        );
        assert_eq!(settings.mode.as_deref(), Some("agent"));
        assert_eq!(settings.model.as_deref(), Some("mercury-3"));
        assert_eq!(settings.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(settings.selected_agent.as_deref(), Some("builder-1"));
        assert_eq!(settings.active_skills, vec!["clean-code".to_string()]);
        assert_eq!(settings.include_scratchpad_in_context, Some(true));
        assert_eq!(settings.tools, Some(vec!["read_file".to_string()]));
    }

    #[test]
    fn sanitize_drops_stale_and_unknown_values() {
        let settings = SessionSettings {
            mode:                          Some("bogus".to_string()),
            model:                         Some("gone-model".to_string()),
            reasoning_effort:              Some("Off".to_string()),
            selected_agent:                Some("removed-agent".to_string()),
            active_skills:                 vec!["known".to_string(), "unknown".to_string()],
            include_scratchpad_in_context: Some(false),
            tools:                         Some(vec![
                "read_file".to_string(),
                "unknown".to_string(),
            ]),
        };
        let out = sanitize_session_settings(
            settings,
            &["mercury-3".to_string()],
            &[agent("builder-1")],
            &["known".to_string()],
            &["read_file".to_string()],
        );
        assert_eq!(out.mode, None);
        assert_eq!(out.model, None);
        assert_eq!(out.reasoning_effort, None);
        assert_eq!(out.selected_agent, None);
        assert_eq!(out.active_skills, vec!["known".to_string()]);
        assert_eq!(out.include_scratchpad_in_context, Some(false));
        assert_eq!(out.tools, Some(vec!["read_file".to_string()]));
    }

    #[test]
    fn sanitize_keeps_valid_values() {
        let settings = SessionSettings {
            mode:                          Some("chat".to_string()),
            model:                         Some("mercury-3".to_string()),
            reasoning_effort:              Some("none".to_string()),
            selected_agent:                Some("builder-1".to_string()),
            active_skills:                 vec!["known".to_string()],
            include_scratchpad_in_context: Some(true),
            tools:                         Some(vec!["read_file".to_string()]),
        };
        let out = sanitize_session_settings(
            settings,
            &["mercury-3".to_string()],
            &[agent("builder-1")],
            &["known".to_string()],
            &["read_file".to_string()],
        );
        assert_eq!(
            out,
            SessionSettings {
                mode:                          Some("chat".to_string()),
                model:                         Some("mercury-3".to_string()),
                reasoning_effort:              Some("none".to_string()),
                selected_agent:                Some("builder-1".to_string()),
                active_skills:                 vec!["known".to_string()],
                include_scratchpad_in_context: Some(true),
                tools:                         Some(vec!["read_file".to_string()]),
            }
        );
    }
}
