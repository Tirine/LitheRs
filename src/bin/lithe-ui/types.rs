use crate::*;

/// Upper bound on cached message-render entries (markdown blocks, search
/// ranges). Overflow clears the whole cache; entries are cheap to recompute.
pub(crate) const MESSAGE_RENDER_CACHE_MAX: usize = 512;

/// Per-message render memoization (M3): parsed markdown blocks and search
/// highlight ranges, keyed by a hash of the content (plus query/regex for
/// ranges) so unchanged messages are not re-derived every frame.
#[derive(Default)]
pub(crate) struct MessageRenderCache {
    markdown: HashMap<u64, Arc<Vec<markdown::Block>>>,
    search:   HashMap<u64, Arc<Vec<(usize, usize)>>>,
}

impl MessageRenderCache {
    /// Parsed markdown blocks for `content`, computing them on miss.
    pub(crate) fn markdown_blocks(&mut self, content: &str) -> Arc<Vec<markdown::Block>> {
        let key = render_cache_key(content, "", false);
        if let Some(blocks) = self.markdown.get(&key) {
            return blocks.clone();
        }
        self.evict_if_full(self.markdown.len());
        let blocks = Arc::new(markdown::parse(content));
        self.markdown.insert(key, blocks.clone());
        blocks
    }

    /// Search highlight ranges for `content` under the current query,
    /// computing them on miss.
    pub(crate) fn search_ranges(
        &mut self,
        content: &str,
        query: &str,
        use_regex: bool,
    ) -> Arc<Vec<(usize, usize)>> {
        let key = render_cache_key(content, query, use_regex);
        if let Some(ranges) = self.search.get(&key) {
            return ranges.clone();
        }
        self.evict_if_full(self.search.len());
        let ranges = Arc::new(lithe_rs::proxy::search::match_ranges(
            content, query, use_regex,
        ));
        self.search.insert(key, ranges.clone());
        ranges
    }

    fn evict_if_full(&mut self, len: usize) {
        if len >= MESSAGE_RENDER_CACHE_MAX {
            self.markdown.clear();
            self.search.clear();
        }
    }
}

fn render_cache_key(content: &str, query: &str, use_regex: bool) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    content.hash(&mut hasher);
    query.hash(&mut hasher);
    use_regex.hash(&mut hasher);
    hasher.finish()
}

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
    pub(crate) fn from_override(spec: &lithe_rs::config::SkillOverride) -> Self {
        Self {
            model:       spec.model.clone().unwrap_or_default(),
            temperature: spec.temperature.map(|t| t.to_string()).unwrap_or_default(),
            max_tokens:  spec.max_tokens.map(|t| t.to_string()).unwrap_or_default(),
        }
    }

    pub(crate) fn to_override(&self) -> lithe_rs::config::SkillOverride {
        lithe_rs::config::SkillOverride {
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
    pub(crate) interval_unit:     lithe_rs::proxy::delay::DelayUnit,
    pub(crate) use_datetime:      bool,
    pub(crate) datetime:          String,
    pub(crate) target_new:        bool,
    pub(crate) target_oldest:     bool,
    pub(crate) target_session_id: Option<String>,
    pub(crate) mode:              lithe_rs::proxy::automation::AutomationMode,
}

impl AutomationDraft {
    pub(crate) fn new() -> Self {
        Self {
            name:              String::new(),
            prompt:            String::new(),
            enabled:           true,
            use_interval:      true,
            interval_value:    DEFAULT_AUTOMATION_INTERVAL_VALUE,
            interval_unit:     lithe_rs::proxy::delay::DelayUnit::Hours,
            use_datetime:      false,
            datetime:          String::new(),
            target_new:        false,
            target_oldest:     false,
            target_session_id: None,
            mode:              lithe_rs::proxy::automation::AutomationMode::Chat,
        }
    }
}

/// Draft for the agent-config editor; built into an `AgentDefinition` on
/// save (Phase 79).
#[derive(Clone)]
pub(crate) struct AgentDraft {
    /// Id of the agent being edited; `None` = a new agent.
    pub(crate) editing_id:    Option<String>,
    pub(crate) name:          String,
    /// Empty = use the UI's current model selection.
    pub(crate) model:         String,
    /// True = expose every registered tool (`None` in the saved definition).
    pub(crate) use_all_tools: bool,
    /// Selected tool names when `use_all_tools` is false.
    pub(crate) tools:         HashSet<String>,
    /// Selected skill names.
    pub(crate) skills:        HashSet<String>,
    pub(crate) system_prompt: String,
}

impl AgentDraft {
    pub(crate) fn new() -> Self {
        Self {
            editing_id:    None,
            name:          String::new(),
            model:         String::new(),
            use_all_tools: true,
            tools:         HashSet::new(),
            skills:        HashSet::new(),
            system_prompt: String::new(),
        }
    }

    /// Load a draft from an existing definition.
    pub(crate) fn from_definition(def: &lithe_rs::proxy::agent::AgentDefinition) -> Self {
        let tools = def.tools.clone().unwrap_or_default();
        Self {
            editing_id:    Some(def.id.clone()),
            name:          def.name.clone(),
            model:         def.model.clone().unwrap_or_default(),
            use_all_tools: def.tools.is_none(),
            tools:         tools.into_iter().collect(),
            skills:        def.skills.iter().cloned().collect(),
            system_prompt: def.system_prompt.clone().unwrap_or_default(),
        }
    }

    /// Build the definition this draft describes. The id is kept when
    /// editing; otherwise a fresh id is derived from the name.
    pub(crate) fn to_definition(&self) -> lithe_rs::proxy::agent::AgentDefinition {
        let id = self
            .editing_id
            .clone()
            .unwrap_or_else(|| agent_id_from_name(&self.name));
        let mut tools = self.tools.iter().cloned().collect::<Vec<_>>();
        tools.sort();
        let mut skills = self.skills.iter().cloned().collect::<Vec<_>>();
        skills.sort();
        lithe_rs::proxy::agent::AgentDefinition {
            id,
            name: self.name.trim().to_string(),
            model: (!self.model.trim().is_empty()).then(|| self.model.trim().to_string()),
            skills,
            tools: if self.use_all_tools {
                None
            } else {
                Some(tools)
            },
            system_prompt: (!self.system_prompt.trim().is_empty())
                .then(|| self.system_prompt.trim().to_string()),
        }
    }
}

/// Process-wide counter appended to timestamps so ids are unique even when
/// several are created within the same millisecond.
static ID_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A unique token: unix millis plus a monotonic process counter.
fn unique_token() -> String {
    let seq = ID_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{seq}", now_unix_millis())
}

/// Derive a stable agent id from a display name: lowercase, spaces to
/// hyphens, and a unique numeric token so ids never collide.
pub(crate) fn agent_id_from_name(name: &str) -> String {
    let base = name
        .trim()
        .to_lowercase()
        .replace(|c: char| !c.is_ascii_alphanumeric(), "-")
        .trim_matches('-')
        .to_string();
    if base.is_empty() {
        format!("agent-{}", unique_token())
    } else {
        format!("{base}-{}", unique_token())
    }
}

/// A unique per-run board identity, prefixed with the agent id for
/// readability on the board.
pub(crate) fn fresh_session_id(agent_id: &str) -> String {
    format!("{agent_id}-s-{}", unique_token())
}

fn now_unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_ids_are_unique_and_prefixed_with_sanitized_name() {
        let a = agent_id_from_name("My Agent!");
        let b = agent_id_from_name("My Agent!");
        assert_ne!(a, b);
        assert!(a.starts_with("my-agent-"), "{a}");
        assert!(b.starts_with("my-agent-"), "{b}");
    }

    #[test]
    fn empty_name_falls_back_to_agent_prefix() {
        let id = agent_id_from_name("   ");
        assert!(id.starts_with("agent-"), "{id}");
    }

    #[test]
    fn session_ids_are_unique_and_carry_agent_prefix() {
        let a = fresh_session_id("builder");
        let b = fresh_session_id("builder");
        assert_ne!(a, b);
        assert!(a.starts_with("builder-s-"), "{a}");
    }
}
