use {serde_json::Value, tokio_util::sync::CancellationToken};

/// A tool the agent can execute.
pub trait Tool: Send + Sync {
    /// Tool name used in the OpenAI `tools` array.
    fn name(&self) -> &str;

    /// Human-readable description sent to the LLM.
    fn description(&self) -> &str;

    /// JSON Schema describing the `parameters` of the tool.
    fn parameters_schema(&self) -> Value;

    /// Execute the tool with the given arguments.
    fn execute(&self, args: &Value) -> Result<String, String>;

    /// Execute the tool with an optional cancellation token. Tools that can
    /// block for a long time (e.g. `run_command`) override this to stop
    /// promptly when the user hits Stop. The default ignores the token.
    fn execute_cancellable(
        &self,
        args: &Value,
        cancel: &Option<CancellationToken>,
    ) -> Result<String, String> {
        let _ = cancel;
        self.execute(args)
    }
}

/// Build the OpenAI-compatible `tools` array entry for a tool.
pub fn to_openai_tool(tool: &dyn Tool) -> Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": tool.name(),
            "description": tool.description(),
            "parameters": tool.parameters_schema(),
        }
    })
}

/// Parse tool-call objects from an assistant message (`tool_calls` array).
pub fn parse_tool_calls(message: &Value) -> Vec<ToolCall> {
    let Some(calls) = message.get("tool_calls").and_then(|c| c.as_array()) else {
        return Vec::new();
    };
    calls
        .iter()
        .filter_map(|call| {
            let id = call.get("id").and_then(|i| i.as_str())?.to_string();
            let name = call
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())?
                .to_string();
            let arguments = call
                .get("function")
                .and_then(|f| f.get("arguments"))
                .and_then(|a| a.as_str())
                .and_then(|a| serde_json::from_str(a).ok())
                .unwrap_or(Value::Null);
            Some(ToolCall {
                id,
                name,
                arguments,
            })
        })
        .collect()
}

/// A single tool-call parsed from the LLM response.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id:        String,
    pub name:      String,
    pub arguments: Value,
}

/// Build a `role: "tool"` message carrying a tool result.
pub fn tool_result_message(call_id: &str, result: &str) -> Value {
    serde_json::json!({
        "role": "tool",
        "tool_call_id": call_id,
        "content": result,
    })
}

#[cfg(test)]
mod tests {
    use {super::*, serde_json::json};

    struct TestTool;

    impl Tool for TestTool {
        fn name(&self) -> &str { "test_tool" }

        fn description(&self) -> &str { "A test tool." }

        fn parameters_schema(&self) -> Value {
            json!({"type": "object", "properties": {"x": {"type": "integer"}}})
        }

        fn execute(&self, _args: &Value) -> Result<String, String> { Ok("done".to_string()) }
    }

    #[test]
    fn to_openai_tool_serializes_schema() {
        let tool = TestTool;
        let v = to_openai_tool(&tool);
        assert_eq!(v["type"], "function");
        assert_eq!(v["function"]["name"], "test_tool");
        assert_eq!(v["function"]["description"], "A test tool.");
        assert_eq!(
            v["function"]["parameters"]["properties"]["x"]["type"],
            "integer"
        );
    }

    #[test]
    fn parse_tool_calls_from_message() {
        let msg = json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [
                {
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "read_file",
                        "arguments": "{\"path\":\"src/main.rs\"}"
                    }
                }
            ]
        });
        let calls = parse_tool_calls(&msg);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "src/main.rs");
    }

    #[test]
    fn parse_tool_calls_empty_when_none() {
        let msg = json!({"role": "assistant", "content": "hi"});
        assert!(parse_tool_calls(&msg).is_empty());
    }

    #[test]
    fn tool_result_message_shapes_output() {
        let v = tool_result_message("call_9", "ok");
        assert_eq!(v["role"], "tool");
        assert_eq!(v["tool_call_id"], "call_9");
        assert_eq!(v["content"], "ok");
    }
}
