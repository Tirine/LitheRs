use {
    super::{pending_edits::PendingEdits, skill::Skill, tool::Tool},
    std::{collections::HashMap, path::PathBuf, sync::Arc},
};

/// Registry of available tools, keyed by name.
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
}

/// The agent's mutable state: available tools plus the working directory
/// context the tools operate against.
#[derive(Clone)]
pub struct AgentState {
    pub registry:       ToolRegistry,
    pub workspace_root: PathBuf,
    /// All known skills, keyed by name.
    pub skills:         HashMap<String, Arc<dyn Skill>>,
    /// Active skills (by name) that contribute instructions to the loop.
    pub active_skills:  Vec<String>,
    /// Staged file edits awaiting user approval (Phase 66.3). Shared with the
    /// read/write tools and the UI's Pending Changes panel.
    pub pending_edits:  Arc<PendingEdits>,
}

impl AgentState {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            registry: ToolRegistry::default(),
            workspace_root,
            skills: HashMap::new(),
            active_skills: Vec::new(),
            pending_edits: Arc::new(PendingEdits::new()),
        }
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) -> bool { self.registry.register(tool) }

    /// Register a skill by name. Returns `false` if the name is taken.
    pub fn register_skill(&mut self, skill: Arc<dyn Skill>) -> bool {
        self.skills
            .insert(skill.name().to_string(), skill)
            .is_none()
    }

    /// Activate a skill by name. Returns `false` if unknown or already active.
    pub fn activate_skill(&mut self, name: impl Into<String>) -> bool {
        let name = name.into();
        if !self.skills.contains_key(&name) || self.active_skills.contains(&name) {
            return false;
        }
        self.active_skills.push(name);
        true
    }

    /// Deactivate a skill by name. Returns `false` if not active.
    pub fn deactivate_skill(&mut self, name: &str) -> bool {
        if let Some(pos) = self.active_skills.iter().position(|n| n == name) {
            self.active_skills.remove(pos);
            true
        } else {
            false
        }
    }

    /// Names of every registered tool, in registry order.
    pub fn tool_names(&self) -> Vec<String> {
        self.registry.iter().map(|t| t.name().to_string()).collect()
    }

    /// Keep only the named tools; `None` keeps every registered tool, an
    /// empty list removes all tools. Unknown names are ignored. This is the
    /// shared primitive the run path uses to apply agent-profile tool
    /// restrictions.
    pub fn restrict_tools(&mut self, tools: Option<&[String]>) {
        let Some(tools) = tools else {
            return;
        };
        self.intersect_tools(tools);
    }

    /// Keep only tools also present in `allowed`. Used to compose a session
    /// restriction with an agent profile: the session can only narrow the
    /// profile's set, never widen it.
    pub fn intersect_tools(&mut self, allowed: &[String]) {
        let mut registry = ToolRegistry::default();
        for tool in self.registry.iter() {
            if allowed.iter().any(|name| name == tool.name()) {
                registry.register(tool.clone());
            }
        }
        self.registry = registry;
    }

    /// Return the names of currently active skills.
    pub fn active_skills(&self) -> &[String] { &self.active_skills }

    /// Return the active skills themselves.
    pub fn get_active_skills(&self) -> Vec<Arc<dyn Skill>> {
        self.active_skills
            .iter()
            .filter_map(|name| self.skills.get(name).cloned())
            .collect()
    }

    /// Collect instructions from all active skills into a single string.
    pub fn active_instructions(&self) -> String {
        let mut parts = Vec::new();
        for skill in self.get_active_skills() {
            if let Some(instr) = skill.instructions() {
                parts.push(format!("[{}] {}", skill.name(), instr));
            }
        }
        parts.join("\n\n")
    }
}

impl ToolRegistry {
    /// Register a tool. Returns `false` if the name is already taken.
    pub fn register(&mut self, tool: Arc<dyn Tool>) -> bool {
        self.tools.insert(tool.name().to_string(), tool).is_none()
    }

    /// Look up a tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> { self.tools.get(name).cloned() }

    /// Iterate over all registered tools.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Tool>> { self.tools.values() }

    pub fn len(&self) -> usize { self.tools.len() }

    pub fn is_empty(&self) -> bool { self.tools.is_empty() }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        serde_json::{Value, json},
        std::sync::Arc,
    };

    struct EchoTool;

    impl Tool for EchoTool {
        fn name(&self) -> &str { "echo" }

        fn description(&self) -> &str { "Echo the input." }

        fn parameters_schema(&self) -> Value {
            json!({"type": "object", "properties": {"text": {"type": "string"}}})
        }

        fn execute(&self, args: &Value) -> Result<String, String> {
            Ok(args["text"].as_str().unwrap_or_default().to_string())
        }
    }

    #[test]
    fn register_and_lookup_by_name() {
        let mut reg = ToolRegistry::default();
        assert!(reg.register(Arc::new(EchoTool)));
        assert!(reg.get("echo").is_some());
        assert!(reg.get("missing").is_none());
    }

    #[test]
    fn duplicate_name_not_overwritten() {
        let mut reg = ToolRegistry::default();
        assert!(reg.register(Arc::new(EchoTool)));
        let second = Arc::new(EchoTool);
        assert!(!reg.register(second));
        assert_eq!(reg.len(), 1);
    }

    struct TestSkill(Option<String>);

    impl Skill for TestSkill {
        fn name(&self) -> &str { "t" }

        fn description(&self) -> &str { "test skill" }

        fn instructions(&self) -> Option<&str> { self.0.as_deref() }
    }

    fn state_with_skill() -> AgentState {
        let mut s = AgentState::new(PathBuf::from("/ws"));
        assert!(s.register_skill(Arc::new(TestSkill(Some("do x".to_string())))));
        s
    }

    #[test]
    fn register_skill_duplicate_rejected() {
        let mut s = AgentState::new(PathBuf::from("/ws"));
        assert!(s.register_skill(Arc::new(TestSkill(Some("a".to_string())))));
        assert!(!s.register_skill(Arc::new(TestSkill(Some("b".to_string())))));
        assert_eq!(s.skills.len(), 1);
    }

    #[test]
    fn activate_unknown_skill_rejected() {
        let mut s = state_with_skill();
        assert!(!s.activate_skill("nope"));
        assert!(s.active_skills().is_empty());
    }

    #[test]
    fn activate_deactivate_roundtrip() {
        let mut s = state_with_skill();
        assert!(s.activate_skill("t"));
        assert_eq!(s.active_skills(), &["t".to_string()]);
        assert!(!s.activate_skill("t"), "double activate rejected");
        assert!(s.deactivate_skill("t"));
        assert!(s.active_skills().is_empty());
        assert!(!s.deactivate_skill("t"), "double deactivate rejected");
    }

    #[test]
    fn active_instructions_only_for_active_skills() {
        let mut s = state_with_skill();
        assert_eq!(s.active_instructions(), "");
        assert!(s.activate_skill("t"));
        let instr = s.active_instructions();
        assert!(instr.contains("[t]") && instr.contains("do x"));
    }

    #[test]
    fn get_active_skills_returns_only_active() {
        let mut s = state_with_skill();
        assert!(s.get_active_skills().is_empty());
        assert!(s.activate_skill("t"));
        let active = s.get_active_skills();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].name(), "t");
    }
}
