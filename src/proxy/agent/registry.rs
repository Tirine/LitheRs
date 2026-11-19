use {
    super::{skill::Skill, tool::Tool},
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
    /// Active skills (by name) that contribute instructions/tools to the loop.
    pub active_skills:  Vec<String>,
}

impl AgentState {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            registry: ToolRegistry::default(),
            workspace_root,
            active_skills: Vec::new(),
        }
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) -> bool { self.registry.register(tool) }

    /// Activate a skill by name. Returns `false` if already active.
    pub fn activate_skill(&mut self, name: impl Into<String>) -> bool {
        let name = name.into();
        if self.active_skills.contains(&name) {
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

    /// Return the names of currently active skills.
    pub fn active_skills(&self) -> &[String] { &self.active_skills }

    /// Collect instructions from all active skills into a single string.
    pub fn active_instructions(&self, skills: &[Arc<dyn Skill>]) -> String {
        let mut parts = Vec::new();
        for skill in skills {
            if self.active_skills.contains(&skill.name().to_string()) {
                if let Some(instr) = skill.instructions() {
                    parts.push(format!("[{}] {}", skill.name(), instr));
                }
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
}
