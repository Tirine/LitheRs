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

/// Typed outcome of an agent loop run, distinguishing the two ways a run can
/// end without a final answer: the iteration cap was reached vs a genuine
/// error (or cancellation). Callers use this to decide whether resuming from
/// the preserved message history is meaningful.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentRunError {
    /// The loop used its whole iteration budget without reaching a final
    /// answer. The accumulated `messages` history is intact and can be
    /// resumed with a fresh budget.
    CapReached { iterations: usize },
    /// A genuine error (or user cancellation). Re-running the original turn
    /// from scratch is the safe recovery.
    Other(String),
}

impl std::fmt::Display for AgentRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AgentRunError::CapReached { iterations } => {
                write!(
                    f,
                    "Agent stopped: reached maximum iterations cap ({iterations})"
                )
            },
            AgentRunError::Other(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for AgentRunError {}

/// Manages the autonomous agent loop (Observe -> Think -> Act -> Observe).
pub struct AgentLoop {
    state:          Arc<AppState>,
    agent_state:    Arc<AgentState>,
    model:          String,
    max_iterations: usize,
    /// Optional channel for structured events (tool calls, finish, cap, error).
    events:         Option<UnboundedSender<AgentEvent>>,
}

/// Whether active-skill instructions should be prepended as a `[Skills]`
/// system message at the start of an agent run: enabled by config, non-empty
/// instructions for the active skills, and the conversation does not already
/// carry a `[Skills]` system message.
fn should_prepend_skill_instructions(
    inject_skills: bool,
    skill_instructions: &str,
    messages: &[Value],
) -> bool {
    inject_skills
        && !skill_instructions.is_empty()
        && !messages.first().is_some_and(|m| {
            m.get("role").and_then(|r| r.as_str()) == Some("system")
                && m.get("content")
                    .and_then(|c| c.as_str())
                    .is_some_and(|c| c.contains("[Skills]"))
        })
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
    /// returning the final response text or a typed error. `messages` is
    /// always kept intact: every assistant message and tool result produced
    /// during the run stays in the array, so callers can resume from it after
    /// [`AgentRunError::CapReached`].
    pub async fn run(
        &self,
        messages: &mut Vec<Value>,
        cancel: Option<CancellationToken>,
    ) -> Result<String, AgentRunError> {
        // Build the tools JSON array
        let tools_json: Vec<Value> = self
            .agent_state
            .registry
            .iter()
            .map(|t| to_openai_tool(t.as_ref()))
            .collect();

        // Resolve per-skill overrides (model/temperature/max_tokens) for the
        // currently active skills, keyed by name in config, and snapshot the
        // skill-instruction injection toggle.
        let (overrides, inject_skills) = {
            let config = self.state.config.read().unwrap();
            let active: Vec<String> = self.agent_state.active_skills().to_vec();
            (
                super::skill::resolve_skill_overrides(&active, &config.skill_overrides),
                config.inject_active_skill_instructions,
            )
        };

        // Prepend active-skill instructions as a system message once per run.
        let skill_instructions = self.agent_state.active_instructions();
        if should_prepend_skill_instructions(inject_skills, &skill_instructions, messages) {
            messages.insert(
                0,
                json!({"role": "system", "content": format!("[Skills] {}", skill_instructions)}),
            );
        }

        for _iteration in 0..self.max_iterations {
            if cancel.as_ref().is_some_and(|t| t.is_cancelled()) {
                return Err(AgentRunError::Other("Agent cancelled by user".to_string()));
            }

            // Construct request body for complete_chat, applying any active
            // skill overrides.
            let mut body = json!({
                "model": self.model,
                "messages": messages,
            });
            if let Some(model) = &overrides.model {
                body["model"] = json!(model);
            }
            if let Some(temperature) = overrides.temperature {
                body["temperature"] = json!(temperature);
            }
            if let Some(max_tokens) = overrides.max_tokens {
                body["max_tokens"] = json!(max_tokens);
            }
            if !tools_json.is_empty() {
                body["tools"] = json!(tools_json);
            }

            // Think step
            let outcome = complete_chat(&self.state, body).await;
            let json_resp = match outcome {
                ChatOutcome::Json(v) => v,
                ChatOutcome::Sse(_) => {
                    let message = "unexpected sse outcome in agent loop".to_string();
                    self.emit(AgentEvent::AgentError {
                        message: message.clone(),
                    });
                    return Err(AgentRunError::Other(message));
                },
            };

            let Some(choice) = json_resp.get("choices").and_then(|c| c.get(0)) else {
                let message = "malformed LLM response: missing choices".to_string();
                self.emit(AgentEvent::AgentError {
                    message: message.clone(),
                });
                return Err(AgentRunError::Other(message));
            };
            let Some(msg) = choice.get("message") else {
                let message = "malformed LLM response: missing message".to_string();
                self.emit(AgentEvent::AgentError {
                    message: message.clone(),
                });
                return Err(AgentRunError::Other(message));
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
                tracing::debug!(content_len = content.len(), "agent finished");
                self.emit(AgentEvent::AgentFinished {
                    content: content.clone(),
                });
                return Ok(content);
            }

            // Act step: execute each tool call
            for call in tool_calls {
                if cancel.as_ref().is_some_and(|t| t.is_cancelled()) {
                    let message = "Agent cancelled by user".to_string();
                    self.emit(AgentEvent::AgentError {
                        message: message.clone(),
                    });
                    return Err(AgentRunError::Other(message));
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
        tracing::debug!(iterations = self.max_iterations, "agent cap reached");
        Err(AgentRunError::CapReached {
            iterations: self.max_iterations,
        })
    }
}

#[cfg(test)]
mod tests {
    use {super::should_prepend_skill_instructions, serde_json::json};

    #[test]
    fn skill_instructions_skipped_when_disabled() {
        // `inject_active_skill_instructions: false` -> never prepended, even
        // when instructions exist and no `[Skills]` message is present.
        let messages = vec![json!({"role": "user", "content": "hi"})];
        assert!(!should_prepend_skill_instructions(
            false,
            "[Skills] Read-only.",
            &messages
        ));
    }

    #[test]
    fn skill_instructions_injected_when_enabled_and_absent() {
        let messages = vec![json!({"role": "user", "content": "hi"})];
        assert!(should_prepend_skill_instructions(
            true,
            "[Skills] Read-only.",
            &messages
        ));
    }

    #[test]
    fn skill_instructions_not_duplicated_when_already_present() {
        let messages = vec![json!({"role": "system", "content": "[Skills] Read-only."})];
        assert!(!should_prepend_skill_instructions(
            true,
            "[Skills] Read-only.",
            &messages
        ));
    }

    #[test]
    fn skill_instructions_skipped_when_no_instructions() {
        let messages = vec![json!({"role": "user", "content": "hi"})];
        assert!(!should_prepend_skill_instructions(true, "", &messages));
    }
}
