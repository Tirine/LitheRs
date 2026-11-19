use {
    super::{
        events::AgentEvent,
        registry::AgentState,
        tool::{parse_tool_calls, to_openai_tool, tool_result_message},
    },
    crate::proxy::{AppState, ChatOutcome, complete_chat},
    serde_json::{Value, json},
    std::sync::Arc,
    tokio::sync::mpsc::UnboundedSender,
    tokio_util::sync::CancellationToken,
};

/// Default agent-loop iteration cap when none is configured.
pub const DEFAULT_MAX_AGENT_ITERATIONS: usize = 10;

/// Manages the autonomous agent loop (Observe -> Think -> Act -> Observe).
pub struct AgentLoop {
    state:          Arc<AppState>,
    agent_state:    Arc<AgentState>,
    model:          String,
    max_iterations: usize,
    /// Optional channel for structured events (tool calls, finish, cap, error).
    events:         Option<UnboundedSender<AgentEvent>>,
}

impl AgentLoop {
    pub fn new(
        state: Arc<AppState>,
        agent_state: Arc<AgentState>,
        model: String,
        max_iterations: usize,
    ) -> Self {
        Self {
            state,
            agent_state,
            model,
            max_iterations: if max_iterations == 0 {
                DEFAULT_MAX_AGENT_ITERATIONS
            } else {
                max_iterations
            },
            events: None,
        }
    }

    /// Attach an event channel; emitted events are sent on it during `run`.
    pub fn with_events(mut self, events: UnboundedSender<AgentEvent>) -> Self {
        self.events = Some(events);
        self
    }

    fn emit(&self, event: AgentEvent) {
        if let Some(tx) = &self.events {
            let _ = tx.send(event);
        }
    }

    /// Run the agent loop with a conversation history (`messages` array),
    /// returning the final response text or error.
    pub async fn run(
        &self,
        messages: &mut Vec<Value>,
        cancel: Option<CancellationToken>,
    ) -> Result<String, String> {
        // Build the tools JSON array
        let tools_json: Vec<Value> = self
            .agent_state
            .registry
            .iter()
            .map(|t| to_openai_tool(t.as_ref()))
            .collect();

        // Prepend active-skill instructions as a system message once per run.
        let skill_instructions = self.agent_state.active_instructions();
        if !skill_instructions.is_empty()
            && !messages.first().is_some_and(|m| {
                m.get("role").and_then(|r| r.as_str()) == Some("system")
                    && m.get("content")
                        .and_then(|c| c.as_str())
                        .is_some_and(|c| c.contains("[Skills]"))
            })
        {
            messages.insert(
                0,
                json!({"role": "system", "content": format!("[Skills] {}", skill_instructions)}),
            );
        }

        for _iteration in 0..self.max_iterations {
            if cancel.as_ref().is_some_and(|t| t.is_cancelled()) {
                return Err("Agent cancelled by user".to_string());
            }

            // Construct request body for complete_chat
            let mut body = json!({
                "model": self.model,
                "messages": messages,
            });
            if !tools_json.is_empty() {
                body["tools"] = json!(tools_json);
            }

            // Think step
            let outcome = complete_chat(&self.state, body).await;
            let json_resp = match outcome {
                ChatOutcome::Json(v) => v,
                ChatOutcome::Sse(_) => {
                    self.emit(AgentEvent::AgentError {
                        message: "unexpected sse outcome in agent loop".to_string(),
                    });
                    return Err("unexpected sse outcome in agent loop".to_string());
                },
            };

            let Some(choice) = json_resp.get("choices").and_then(|c| c.get(0)) else {
                self.emit(AgentEvent::AgentError {
                    message: "malformed LLM response: missing choices".to_string(),
                });
                return Err("malformed LLM response: missing choices".to_string());
            };
            let Some(msg) = choice.get("message") else {
                self.emit(AgentEvent::AgentError {
                    message: "malformed LLM response: missing message".to_string(),
                });
                return Err("malformed LLM response: missing message".to_string());
            };

            // Push assistant message to history
            messages.push(msg.clone());

            // Check for tool calls
            let tool_calls = parse_tool_calls(msg);
            if tool_calls.is_empty() {
                // No tool calls — agent has finished and returned text content
                let content = msg
                    .get("content")
                    .and_then(|c| c.as_str())
                    .unwrap_or_default()
                    .to_string();
                self.emit(AgentEvent::AgentFinished {
                    content: content.clone(),
                });
                return Ok(content);
            }

            // Act step: execute each tool call
            for call in tool_calls {
                if cancel.as_ref().is_some_and(|t| t.is_cancelled()) {
                    self.emit(AgentEvent::AgentError {
                        message: "Agent cancelled by user".to_string(),
                    });
                    return Err("Agent cancelled by user".to_string());
                }

                self.emit(AgentEvent::ToolCallStarted {
                    call_id:   call.id.clone(),
                    name:      call.name.clone(),
                    arguments: call.arguments.clone(),
                });

                let tool_result = match self.agent_state.registry.get(&call.name) {
                    Some(tool) => {
                        match tool.execute(&call.arguments) {
                            Ok(res) => res,
                            Err(err) => format!("Error executing tool '{}': {}", call.name, err),
                        }
                    },
                    None => format!("Error: unknown tool '{}'", call.name),
                };

                self.emit(AgentEvent::ToolCallFinished {
                    call_id: call.id.clone(),
                    name:    call.name.clone(),
                    result:  tool_result.clone(),
                });

                // Push tool result message to history
                messages.push(tool_result_message(&call.id, &tool_result));
            }
        }

        self.emit(AgentEvent::AgentCapReached {
            iterations: self.max_iterations,
        });
        Err(format!(
            "Agent stopped: reached maximum iterations cap ({})",
            self.max_iterations
        ))
    }
}
