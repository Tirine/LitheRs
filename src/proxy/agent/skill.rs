use {
    super::tool::Tool,
    std::{path::Path, sync::Arc},
};

/// A runtime skill that encapsulates a set of instructions or tools.
/// It wraps a `Tool` or provides a system prompt fragment.
pub trait Skill: Send + Sync {
    /// Unique name of the skill.
    fn name(&self) -> &str;

    /// Description of what the skill does.
    fn description(&self) -> &str;

    /// Optional instructions or system prompt fragment injected when active.
    fn instructions(&self) -> Option<&str> { None }

    /// Optional associated tool provided by this skill.
    fn tool(&self) -> Option<Arc<dyn Tool>> { None }
}

/// Simple skill implementation wrapping metadata and instructions/tool.
#[derive(Clone)]
pub struct BasicSkill {
    name:         String,
    description:  String,
    instructions: Option<String>,
    tool:         Option<Arc<dyn Tool>>,
}

impl BasicSkill {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        instructions: Option<impl Into<String>>,
        tool: Option<Arc<dyn Tool>>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            instructions: instructions.map(Into::into),
            tool,
        }
    }
}

impl Skill for BasicSkill {
    fn name(&self) -> &str { &self.name }

    fn description(&self) -> &str { &self.description }

    fn instructions(&self) -> Option<&str> { self.instructions.as_deref() }

    fn tool(&self) -> Option<Arc<dyn Tool>> { self.tool.clone() }
}

/// Parse a `SKILL.md` file (or string content with front matter / headings)
/// into name, description, and instructions.
/// Format expected:
/// ---
/// name: foo
/// description: bar
/// ---
/// optional instructions markdown...
pub fn parse_skill_markdown(content: &str) -> Result<(String, String, String), String> {
    let content = content.trim();
    let mut name = String::new();
    let mut description = String::new();
    let body;

    if content.starts_with("---") {
        let parts: Vec<&str> = content.splitn(3, "---").collect();
        if parts.len() >= 3 {
            let front = parts[1];
            body = parts[2].trim().to_string();
            for line in front.lines() {
                let line = line.trim();
                if let Some(val) = line.strip_prefix("name:") {
                    name = val.trim().trim_matches('"').trim_matches('\'').to_string();
                } else if let Some(val) = line.strip_prefix("description:") {
                    description = val.trim().trim_matches('"').trim_matches('\'').to_string();
                }
            }
        } else {
            body = content.to_string();
        }
    } else {
        // Fallback: first heading as name, rest as body
        body = content.to_string();
    }

    if name.is_empty() {
        return Err("missing skill name in front matter".to_string());
    }
    if description.is_empty() {
        return Err("missing skill description in front matter".to_string());
    }

    Ok((name, description, body))
}

/// Load a skill from a `SKILL.md` file path.
pub fn load_skill_from_path(path: &Path) -> Result<BasicSkill, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read skill file {:?}: {}", path, e))?;
    let (name, description, instructions) = parse_skill_markdown(&text)?;
    Ok(BasicSkill::new(name, description, Some(instructions), None))
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        serde_json::{Value, json},
    };

    #[test]
    fn parse_valid_skill_markdown() {
        let md = "---\nname: \"rust-helper\"\ndescription: \"Helps write Rust code\"\n---\nAlways \
                  use fixed-size arrays.";
        let (name, desc, body) = parse_skill_markdown(md).unwrap();
        assert_eq!(name, "rust-helper");
        assert_eq!(desc, "Helps write Rust code");
        assert_eq!(body, "Always use fixed-size arrays.");
    }

    #[test]
    fn parse_missing_front_matter_fails() {
        let md = "Just some text without front matter.";
        assert!(parse_skill_markdown(md).is_err());
    }

    struct DummyTool;
    impl Tool for DummyTool {
        fn name(&self) -> &str { "dummy" }

        fn description(&self) -> &str { "Dummy tool" }

        fn parameters_schema(&self) -> Value { json!({}) }

        fn execute(&self, _args: &Value) -> Result<String, String> { Ok("ok".into()) }
    }

    #[test]
    fn basic_skill_properties() {
        let tool = Arc::new(DummyTool);
        let skill = BasicSkill::new("test", "desc", Some("instr"), Some(tool.clone()));
        assert_eq!(skill.name(), "test");
        assert_eq!(skill.description(), "desc");
        assert_eq!(skill.instructions(), Some("instr"));
        assert!(skill.tool().is_some());
    }
}
