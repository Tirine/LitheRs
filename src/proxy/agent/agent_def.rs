//! Named agent definitions (Phase 79): a persisted set of agent profiles the
//! UI can switch between. Each definition carries an identity, a display
//! name, an optional model override, the skills to activate, the tools to
//! expose (empty = all registered), and an optional custom system prompt.

use {
    super::registry::AgentState,
    serde::{Deserialize, Serialize},
    std::{fs, path::PathBuf},
};

/// A named agent profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentDefinition {
    /// Stable identity; also the `agent_id` used for advisory file claims.
    pub id:            String,
    /// Display name shown in the UI picker.
    pub name:          String,
    /// Model override for runs; `None` = use the UI's current model selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model:         Option<String>,
    /// Skill names to activate for this agent. Unknown names are ignored at
    /// run time; empty = no skills.
    #[serde(default)]
    pub skills:        Vec<String>,
    /// Tool names to expose. `None` = all registered tools; an empty list =
    /// no tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools:         Option<Vec<String>>,
    /// Extra system prompt prepended to the run; `None` = none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
}

impl AgentDefinition {
    /// Apply this definition's skill and tool selection onto a cloned run
    /// `AgentState`. Skills unknown to the base state are dropped; a
    /// `Some(tools)` list restricts the registry to exactly those tools
    /// (empty list = no tools); `None` keeps every registered tool.
    pub fn apply_to(&self, base: &mut AgentState) {
        if !self.skills.is_empty() {
            base.active_skills = self
                .skills
                .iter()
                .filter(|name| base.skills.contains_key(*name))
                .cloned()
                .collect();
        }
        base.restrict_tools(self.tools.as_deref());
    }
}

/// Persists `AgentDefinition`s as `agents.json` in a directory (the session
/// dir). Writes are atomic (tmp + rename), matching the board-store pattern.
#[derive(Debug, Clone)]
pub struct AgentStore {
    dir: PathBuf,
}

impl AgentStore {
    pub fn new(dir: PathBuf) -> Self { Self { dir } }

    fn path(&self) -> PathBuf { self.dir.join("agents.json") }

    /// Load all definitions; a missing file yields an empty list.
    pub fn load(&self) -> Result<Vec<AgentDefinition>, String> {
        let path = self.path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text = fs::read_to_string(&path).map_err(|e| format!("read agents: {e}"))?;
        serde_json::from_str(&text).map_err(|e| format!("parse agents: {e}"))
    }

    /// Persist definitions atomically. Creates the directory if needed.
    pub fn save(&self, agents: &[AgentDefinition]) -> Result<(), String> {
        fs::create_dir_all(&self.dir).map_err(|e| format!("create session dir: {e}"))?;
        let tmp = self.dir.join("agents.json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(agents).unwrap())
            .map_err(|e| format!("write agents: {e}"))?;
        fs::rename(&tmp, self.path()).map_err(|e| format!("rename agents: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use {super::*, tempfile::TempDir};

    fn def(id: &str) -> AgentDefinition {
        AgentDefinition {
            id:            id.to_string(),
            name:          format!("Agent {id}"),
            model:         None,
            skills:        vec!["clean-code".to_string()],
            tools:         Some(vec!["read_file".to_string()]),
            system_prompt: Some("Be tidy.".to_string()),
        }
    }

    #[test]
    fn missing_file_loads_empty() {
        let tmp = TempDir::new().unwrap();
        let store = AgentStore::new(tmp.path().to_path_buf());
        assert!(store.load().unwrap().is_empty());
    }

    #[test]
    fn save_load_round_trip() {
        let tmp = TempDir::new().unwrap();
        let store = AgentStore::new(tmp.path().to_path_buf());
        store.save(&[def("a"), def("b")]).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded, vec![def("a"), def("b")]);
    }

    #[test]
    fn save_overwrites_previous_contents() {
        let tmp = TempDir::new().unwrap();
        let store = AgentStore::new(tmp.path().to_path_buf());
        store.save(&[def("a")]).unwrap();
        store.save(&[def("b")]).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "b");
    }

    fn state_with_tools_and_skills() -> AgentState {
        use {super::super::skill::Skill, std::sync::Arc};
        struct NamedSkill(&'static str);
        impl Skill for NamedSkill {
            fn name(&self) -> &str { self.0 }

            fn description(&self) -> &str { "test" }

            fn instructions(&self) -> Option<&str> { None }
        }
        struct ToolX;
        impl super::super::tool::Tool for ToolX {
            fn name(&self) -> &str { "read_file" }

            fn description(&self) -> &str { "read" }

            fn parameters_schema(&self) -> serde_json::Value { serde_json::json!({}) }

            fn execute(&self, _: &serde_json::Value) -> Result<String, String> { Ok(String::new()) }
        }
        struct ToolY;
        impl super::super::tool::Tool for ToolY {
            fn name(&self) -> &str { "run_command" }

            fn description(&self) -> &str { "run" }

            fn parameters_schema(&self) -> serde_json::Value { serde_json::json!({}) }

            fn execute(&self, _: &serde_json::Value) -> Result<String, String> { Ok(String::new()) }
        }
        let mut s = AgentState::new(std::path::PathBuf::from("/ws"));
        s.register(Arc::new(ToolX));
        s.register(Arc::new(ToolY));
        s.register_skill(Arc::new(NamedSkill("clean-code")));
        s.register_skill(Arc::new(NamedSkill("tidy")));
        s.activate_skill("clean-code");
        s
    }

    #[test]
    fn apply_to_restricts_tools_to_list() {
        let mut base = state_with_tools_and_skills();
        let def = AgentDefinition {
            id:            "a".into(),
            name:          "A".into(),
            model:         None,
            skills:        vec![],
            tools:         Some(vec!["read_file".into()]),
            system_prompt: None,
        };
        def.apply_to(&mut base);
        assert_eq!(base.tool_names(), vec!["read_file"]);
    }

    #[test]
    fn apply_to_empty_tools_yields_no_tools() {
        let mut base = state_with_tools_and_skills();
        let def = AgentDefinition {
            id:            "a".into(),
            name:          "A".into(),
            model:         None,
            skills:        vec![],
            tools:         Some(vec![]),
            system_prompt: None,
        };
        def.apply_to(&mut base);
        assert!(base.tool_names().is_empty());
    }

    #[test]
    fn apply_to_none_tools_keeps_all() {
        let mut base = state_with_tools_and_skills();
        let def = AgentDefinition {
            id:            "a".into(),
            name:          "A".into(),
            model:         None,
            skills:        vec![],
            tools:         None,
            system_prompt: None,
        };
        def.apply_to(&mut base);
        assert_eq!(base.tool_names().len(), 2);
    }

    #[test]
    fn intersect_tools_narrows_to_allowed_names() {
        let mut base = state_with_tools_and_skills();
        base.intersect_tools(&["read_file".to_string()]);
        assert_eq!(base.tool_names(), vec!["read_file"]);
    }

    #[test]
    fn intersect_tools_empty_yields_no_tools() {
        let mut base = state_with_tools_and_skills();
        base.intersect_tools(&[]);
        assert!(base.tool_names().is_empty());
    }

    #[test]
    fn restrict_tools_none_keeps_all() {
        let mut base = state_with_tools_and_skills();
        base.restrict_tools(None);
        assert_eq!(base.tool_names().len(), 2);
    }

    #[test]
    fn apply_to_sets_known_skills_and_ignores_unknown() {
        let mut base = state_with_tools_and_skills();
        let def = AgentDefinition {
            id:            "a".into(),
            name:          "A".into(),
            model:         None,
            skills:        vec!["tidy".into(), "nope".into()],
            tools:         None,
            system_prompt: None,
        };
        def.apply_to(&mut base);
        assert_eq!(base.active_skills(), &["tidy".to_string()]);
    }
}
