//! Structured events emitted by the agent loop, consumed by UI inspectors.

use serde_json::Value;

/// Build the conversation-visible JSON value for a completed tool step: the
/// call name and serialized arguments plus the result string. Mirrors the
/// shape of upstream OpenAI tool-call chunks so the message-list renderer can
/// treat both uniformly.
pub fn tool_call_step_value(name: &str, arguments: &Value, result: &str) -> Value {
    serde_json::json!({
        "function": {
            "name": name,
            "arguments": serde_json::to_string(arguments).unwrap_or_default(),
        },
        "result": result,
    })
}

/// An event emitted during an agent run.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// A tool call was requested by the model.
    ToolCallStarted {
        call_id:   String,
        name:      String,
        arguments: Value,
    },
    /// A tool call finished with a result (or an error string).
    ToolCallFinished {
        call_id: String,
        name:    String,
        result:  String,
    },
    /// The agent produced a final text answer.
    AgentFinished { content: String },
    /// The agent hit the iteration cap.
    AgentCapReached { iterations: usize },
    /// The agent run errored out.
    AgentError { message: String },
}

#[cfg(test)]
mod tests {
    use {super::tool_call_step_value, serde_json::json};

    #[test]
    fn tool_step_value_includes_name_arguments_and_result() {
        let value = tool_call_step_value("read_file", &json!({ "path": "src/main.rs" }), "ok");
        assert_eq!(value["function"]["name"], "read_file");
        assert_eq!(value["function"]["arguments"], r#"{"path":"src/main.rs"}"#);
        assert_eq!(value["result"], "ok");
    }

    #[test]
    fn tool_step_value_serializes_non_string_arguments() {
        let value = tool_call_step_value("search", &json!([1, 2]), "done");
        assert_eq!(value["function"]["arguments"], "[1,2]");
    }
}
