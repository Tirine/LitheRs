use crate::*;

#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Message {
    pub(crate) role:       String,
    pub(crate) content:    String,
    /// Optional reasoning/thinking text, rendered separately from content.
    pub(crate) reasoning:  Option<String>,
    pub(crate) tool_calls: Vec<serde_json::Value>,
}

/// A tool call that has started but not yet finished. `interrupted` is set
/// when Stop aborts the run while the tool is still executing, so the row
/// remains visible (marked stopped) instead of disappearing.
pub(crate) struct PendingToolCall {
    pub(crate) name:        String,
    pub(crate) arguments:   serde_json::Value,
    pub(crate) interrupted: bool,
}

impl From<SessionMessage> for Message {
    fn from(m: SessionMessage) -> Self {
        Self {
            role:       m.role,
            content:    m.content,
            reasoning:  m.reasoning,
            tool_calls: m.tool_calls.unwrap_or_default(),
        }
    }
}

impl From<&Message> for SessionMessage {
    fn from(m: &Message) -> Self {
        Self {
            role:       m.role.clone(),
            content:    m.content.clone(),
            reasoning:  m.reasoning.clone(),
            tool_calls: Some(m.tool_calls.clone()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Chat,
    Agent,
}

/// How the most recent agent run ended, parsed from the `_lithe_agent` meta
/// field. Drives the Continue / Try again buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentOutcome {
    /// Hit the iteration cap; the run can continue from preserved history.
    Cap,
    /// Ended in a genuine error; the last turn can be retried.
    Error,
}

impl AgentOutcome {
    pub(crate) fn from_meta(value: &str) -> Option<Self> {
        match value {
            "cap" => Some(Self::Cap),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Outcome of a background manual-summarize (Phase 65.3).
pub(crate) enum SummarizeOutcome {
    /// The rebuilt message array (head + summary + retained tail).
    Done(Vec<serde_json::Value>),
    /// The compactor rejected the request (e.g. no compactor configured).
    Failed(String),
}

/// Editable per-skill override draft. Empty strings mean "unset".
#[derive(Clone, Default)]
pub(crate) struct SkillOverrideDraft {
    pub(crate) model:       String,
    pub(crate) temperature: String,
    pub(crate) max_tokens:  String,
}

impl SkillOverrideDraft {
    pub(crate) fn from_override(spec: &lithe_proxy::config::SkillOverride) -> Self {
        Self {
            model:       spec.model.clone().unwrap_or_default(),
            temperature: spec.temperature.map(|t| t.to_string()).unwrap_or_default(),
            max_tokens:  spec.max_tokens.map(|t| t.to_string()).unwrap_or_default(),
        }
    }

    pub(crate) fn to_override(&self) -> lithe_proxy::config::SkillOverride {
        lithe_proxy::config::SkillOverride {
            model:       (!self.model.trim().is_empty()).then(|| self.model.trim().to_string()),
            temperature: self.temperature.trim().parse::<f64>().ok(),
            max_tokens:  self.max_tokens.trim().parse::<u64>().ok(),
        }
    }
}

/// Draft for the automation editor; built into an `Automation` on save.
#[derive(Clone)]
pub(crate) struct AutomationDraft {
    pub(crate) name:              String,
    pub(crate) prompt:            String,
    pub(crate) enabled:           bool,
    pub(crate) use_interval:      bool,
    pub(crate) interval_value:    u64,
    pub(crate) interval_unit:     lithe_proxy::proxy::delay::DelayUnit,
    pub(crate) use_datetime:      bool,
    pub(crate) datetime:          String,
    pub(crate) target_new:        bool,
    pub(crate) target_session_id: Option<String>,
    pub(crate) mode:              lithe_proxy::proxy::automation::AutomationMode,
}

impl AutomationDraft {
    pub(crate) fn new() -> Self {
        Self {
            name:              String::new(),
            prompt:            String::new(),
            enabled:           true,
            use_interval:      true,
            interval_value:    1,
            interval_unit:     lithe_proxy::proxy::delay::DelayUnit::Hours,
            use_datetime:      false,
            datetime:          String::new(),
            target_new:        false,
            target_session_id: None,
            mode:              lithe_proxy::proxy::automation::AutomationMode::Chat,
        }
    }
}
