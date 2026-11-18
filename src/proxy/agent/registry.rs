use super::tool::Tool;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Registry of available tools, keyed by name.
#[derive(Default)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
}

/// The agent's mutable state: available tools plus the working directory
/// context the tools operate against.
pub struct AgentState {
    pub registry: ToolRegistry,
    pub workspace_root: PathBuf,
}

impl AgentState {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            registry: ToolRegistry::default(),
            workspace_root,
        }
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) -> bool {
        self.registry.register(tool)
    }
}

impl ToolRegistry {
    /// Register a tool. Returns `false` if the name is already taken.
    pub fn register(&mut self, tool: Arc<dyn Tool>) -> bool {
        self.tools.insert(tool.name().to_string(), tool).is_none()
    }

    /// Look up a tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Iterate over all registered tools.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Tool>> {
        self.tools.values()
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::sync::Arc;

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
