use {
    super::{
        events::AgentEvent,
        registry::AgentState,
        tool::{parse_tool_calls, to_openai_tool, tool_result_message},
    },
    crate::{
        config::SkillOverride,
        proxy::{AppState, ChatOutcome, complete_chat},
    },
    serde_json::{Value, json},
    std::sync::Arc,
    tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender},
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

/// Default agent identity used when no explicit id is set.
pub const DEFAULT_AGENT_ID: &str = "default";

/// Manages the autonomous agent loop (Observe -> Think -> Act -> Observe).
pub struct AgentLoop {
    state:            Arc<AppState>,
    agent_state:      Arc<AgentState>,
    model:            String,
    max_iterations:   usize,
    /// Optional channel for structured events (tool calls, finish, cap, error).
    events:           Option<UnboundedSender<AgentEvent>>,
    /// Optional channel for steering messages: user prompts injected mid-run
    /// are appended to the conversation before the next iteration's request.
    steer:            Option<UnboundedReceiver<String>>,
    /// Per-run reasoning-effort override; `None` lets the proxy's per-model
    /// config injection apply.
    reasoning_effort: Option<String>,
    /// Identity used for advisory file claims (Phase 78). `default` is the
    /// implicit single-agent fallback before named agents exist (Phase 79).
    agent_id:         String,
    /// Per-run board identity (unique per session). Board posts, targeted
    /// messages, and waits use this id; defaults to `agent_id` when no
    /// explicit session id is provided.
    session_id:       String,
    /// Board store used to surface unread targeted messages after each tool
    /// round; `None` disables the notification.
    board_store:      Option<crate::persist::BoardStore>,
}

/// Build the request body for the agent loop's chat-completions call: the
/// model, conversation, tools, active-skill overrides, and an optional per-run
/// reasoning-effort override (client-set, so it wins over config injection).
fn build_agent_body(
    model: &str,
    messages: &[Value],
    tools: &[Value],
    overrides: &SkillOverride,
    reasoning_effort: &Option<String>,
) -> Value {
    let mut body = json!({
        "model": model,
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
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    if let Some(effort) = reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
    body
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

/// The system message announcing the agent's identity for advisory file
/// claims and its per-run board identity, or `None` for the default implicit
/// identity. Named agents (Phase 79) set a real id and need to know it; the
/// single implicit agent does not.
fn agent_identity_message(agent_id: &str, session_id: &str) -> Option<Value> {
    (agent_id != DEFAULT_AGENT_ID).then(|| {
        json!({"role": "system", "content": format!(
            concat!(
                "Your agent ID is '{}'. Use it as agent_id when claiming or releasing files. ",
                "Your board identity is '{}'; use it as agent_id/sender when posting board ",
                "messages or waiting for replies.",
            ),
            agent_id,
            session_id
        )})
    })
}

/// Append a system notice about unread targeted board messages, if any, and
/// mark them read. Called after each tool-call round so the agent never misses
/// a direct message. Broadcast messages never trigger a notice.
fn notify_targeted_unread(
    board: Option<&crate::persist::BoardStore>,
    agent_id: &str,
    messages: &mut Vec<Value>,
) {
    let Some(board) = board else {
        return;
    };
    let Ok(unread) = board.unread_targeted(agent_id) else {
        return;
    };
    if unread.is_empty() {
        return;
    }
    let lines: Vec<String> = unread
        .iter()
        .map(|(scope, m)| format!("[{scope}] {}: {}", m.sender, m.text))
        .collect();
    let notice = format!(
        "You have unread targeted messages on the board:\n{}",
        lines.join("\n")
    );
    messages.push(json!({ "role": "system", "content": notice }));
    let _ = board.mark_targeted_read(agent_id);
}

/// Append any pending steering messages as user messages before the next
/// iteration's request. Messages arrive through `steer` (Alt+Enter in the UI)
/// and are consumed in arrival order.
fn drain_steer_messages(steer: &mut Option<UnboundedReceiver<String>>, messages: &mut Vec<Value>) {
    if let Some(rx) = steer {
        while let Ok(msg) = rx.try_recv() {
            messages.push(json!({"role": "user", "content": msg}));
        }
    }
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
            steer: None,
            reasoning_effort: None,
            agent_id: DEFAULT_AGENT_ID.to_string(),
            session_id: DEFAULT_AGENT_ID.to_string(),
            board_store: None,
        }
    }

    /// Set a per-run reasoning-effort override injected into every request body
    /// (`none`/`minimal`/`low`/`medium`/`high`/`xhigh`); `None` lets the
    /// proxy's per-model config apply. `none` explicitly disables thinking.
    pub fn with_reasoning_effort(mut self, effort: Option<String>) -> Self {
        self.reasoning_effort = effort;
        self
    }

    /// Set the identity used for advisory file claims (Phase 78).
    pub fn with_agent_id(mut self, agent_id: impl Into<String>) -> Self {
        let agent_id = agent_id.into();
        if self.session_id == DEFAULT_AGENT_ID {
            self.session_id = agent_id.clone();
        }
        self.agent_id = agent_id;
        self
    }

    /// Set the per-run board identity. Board posts, targeted messages, and
    /// waits use this id; defaults to the agent id.
    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = session_id.into();
        self
    }

    /// Attach the board store used to surface unread targeted messages after
    /// each tool round.
    pub fn with_board_store(mut self, board_store: crate::persist::BoardStore) -> Self {
        self.board_store = Some(board_store);
        self
    }

    /// Attach an event channel; emitted events are sent on it during `run`.
    pub fn with_events(mut self, events: UnboundedSender<AgentEvent>) -> Self {
        self.events = Some(events);
        self
    }

    /// Attach a steering channel; each pending message is appended as a user
    /// message before the next iteration's request (mid-run intervention).
    pub fn with_steer(mut self, steer: UnboundedReceiver<String>) -> Self {
        self.steer = Some(steer);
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
        &mut self,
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
        let prepend =
            should_prepend_skill_instructions(inject_skills, &skill_instructions, messages);
        tracing::debug!(
            inject_skills,
            skill_instructions_len = skill_instructions.len(),
            prepend,
            first_role = messages
                .first()
                .and_then(|m| m.get("role"))
                .and_then(|r| r.as_str()),
            "agent skill-instruction injection decision",
        );
        if prepend {
            messages.insert(
                0,
                json!({"role": "system", "content": format!("[Skills] {}", skill_instructions)}),
            );
        }

        // Inform the agent of its identity for advisory file claims and its
        // per-run board identity.
        if let Some(identity) = agent_identity_message(&self.agent_id, &self.session_id) {
            messages.insert(0, identity);
        }

        for _iteration in 0..self.max_iterations {
            if cancel.as_ref().is_some_and(|t| t.is_cancelled()) {
                return Err(AgentRunError::Other("Agent cancelled by user".to_string()));
            }
            drain_steer_messages(&mut self.steer, messages);

            // Construct request body for complete_chat, applying any active
            // skill overrides and the per-run reasoning-effort override.
            let body = build_agent_body(
                &self.model,
                messages,
                &tools_json,
                &overrides,
                &self.reasoning_effort,
            );

            // Think step. Cooperative cancellation: Stop aborts the wait for
            // a long upstream request promptly instead of letting it run to
            // completion (57.4.1). The dropped future tears down the in-flight
            // upstream call (slot release, connection close) via its normal
            // drop paths.
            let outcome = match &cancel {
                Some(token) => {
                    tokio::select! {
                        biased;
                        _ = token.cancelled() => {
                            let message = "Agent cancelled by user".to_string();
                            self.emit(AgentEvent::AgentError {
                                message: message.clone(),
                            });
                            return Err(AgentRunError::Other(message));
                        }
                        o = complete_chat(&self.state, body) => o,
                    }
                },
                None => complete_chat(&self.state, body).await,
            };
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

                let mut tool_result = match self.agent_state.registry.get(&call.name) {
                    Some(tool) => {
                        match tool.execute_cancellable(&call.arguments, &cancel) {
                            Ok(res) => res,
                            Err(err) => format!("Error executing tool '{}': {}", call.name, err),
                        }
                    },
                    None => format!("Error: unknown tool '{}'", call.name),
                };

                if call.name == "compact_context" {
                    let tail_turns = call
                        .arguments
                        .get("tail_turns")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(4) as usize;
                    let goal_tokens = call.arguments.get("goal_tokens").and_then(|v| v.as_u64());
                    match crate::proxy::compaction::compact_messages_goal(
                        &self.state,
                        messages,
                        tail_turns,
                        goal_tokens,
                        "agent-compact",
                    )
                    .await
                    {
                        Ok(rebuilt) => {
                            *messages = rebuilt;
                            tool_result = "Context compacted successfully. Older turns \
                                           summarized; tail preserved in place."
                                .to_string();
                        },
                        Err(e) => {
                            tool_result = format!("Compaction failed: {:?}", e);
                        },
                    }
                }

                self.emit(AgentEvent::ToolCallFinished {
                    call_id: call.id.clone(),
                    name:    call.name.clone(),
                    result:  tool_result.clone(),
                });

                // Push tool result message to history
                messages.push(tool_result_message(&call.id, &tool_result));
            }

            // Surface unread targeted board messages after this tool round so
            // the agent sees direct messages before its next think step.
            notify_targeted_unread(self.board_store.as_ref(), &self.session_id, messages);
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
    use {
        super::{
            agent_identity_message,
            build_agent_body,
            drain_steer_messages,
            notify_targeted_unread,
            should_prepend_skill_instructions,
        },
        crate::config::SkillOverride,
        serde_json::{Value, json},
        tempfile::TempDir,
    };

    #[test]
    fn notify_targeted_unread_appends_notice_and_marks_read() {
        let tmp = TempDir::new().unwrap();
        let board = crate::persist::BoardStore {
            workspace_root: tmp.path().to_path_buf(),
            global_path:    tmp.path().join("global.json"),
        };
        board
            .append_workspace_message(crate::persist::BoardMessage {
                id:            1,
                sender:        "alice".to_string(),
                timestamp:     1,
                text:          "hello a".to_string(),
                target_agents: vec!["a".to_string()],
                expect_reply:  None,
                reply_to:      None,
            })
            .unwrap();

        let mut messages: Vec<Value> = vec![];
        notify_targeted_unread(Some(&board), "a", &mut messages);
        assert_eq!(messages.len(), 1);
        let content = messages[0]["content"].as_str().unwrap();
        assert!(content.contains("unread targeted messages"), "{content}");
        assert!(content.contains("hello a"), "{content}");

        // Notified once: a second call appends nothing.
        notify_targeted_unread(Some(&board), "a", &mut messages);
        assert_eq!(messages.len(), 1);
    }

    #[test]
    fn notify_targeted_unread_noop_without_board_or_messages() {
        let mut messages: Vec<Value> = vec![];
        notify_targeted_unread(None, "a", &mut messages);
        assert!(messages.is_empty());

        let tmp = TempDir::new().unwrap();
        let board = crate::persist::BoardStore {
            workspace_root: tmp.path().to_path_buf(),
            global_path:    tmp.path().join("global.json"),
        };
        notify_targeted_unread(Some(&board), "a", &mut messages);
        assert!(messages.is_empty());
    }

    #[test]
    fn build_agent_body_injects_reasoning_effort_when_set() {
        let body = build_agent_body(
            "m",
            &[json!({"role": "user", "content": "hi"})],
            &[],
            &SkillOverride::default(),
            &Some("high".to_string()),
        );
        assert_eq!(body["reasoning_effort"], "high");
        assert_eq!(body["messages"][0]["role"], "user");
    }

    #[test]
    fn build_agent_body_omits_reasoning_effort_when_none() {
        let body = build_agent_body(
            "m",
            &[json!({"role": "user", "content": "hi"})],
            &[],
            &SkillOverride::default(),
            &None,
        );
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn build_agent_body_applies_skill_overrides() {
        let overrides = SkillOverride {
            model:       Some("other".to_string()),
            temperature: Some(0.2),
            max_tokens:  Some(100),
        };
        let body = build_agent_body("m", &[], &[], &overrides, &None);
        assert_eq!(body["model"], "other");
        assert_eq!(body["temperature"], 0.2);
        assert_eq!(body["max_tokens"], 100);
    }

    #[test]
    fn build_agent_body_includes_tools_when_non_empty() {
        let body = build_agent_body(
            "m",
            &[],
            &[json!({"type": "function", "function": {"name": "f"}})],
            &SkillOverride::default(),
            &None,
        );
        assert_eq!(body["tools"][0]["function"]["name"], "f");
    }

    #[test]
    fn drain_steer_messages_appends_in_arrival_order() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send("first".to_string()).unwrap();
        tx.send("second".to_string()).unwrap();
        let mut messages = vec![json!({"role": "user", "content": "original"})];
        drain_steer_messages(&mut Some(rx), &mut messages);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["content"], "first");
        assert_eq!(messages[2]["content"], "second");
    }

    #[test]
    fn drain_steer_messages_noop_when_none_pending() {
        let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut messages = vec![json!({"role": "user", "content": "original"})];
        drain_steer_messages(&mut Some(rx), &mut messages);
        assert_eq!(messages.len(), 1);
    }

    #[test]
    fn agent_identity_message_none_for_default_id() {
        assert!(agent_identity_message(super::DEFAULT_AGENT_ID, "default").is_none());
    }

    #[test]
    fn agent_identity_message_injects_named_agent_id_and_session_id() {
        let msg = agent_identity_message("builder", "builder-s-42").unwrap();
        assert_eq!(msg["role"], "system");
        let content = msg["content"].as_str().unwrap();
        assert!(content.contains("builder"), "{content}");
        assert!(content.contains("builder-s-42"), "{content}");
        assert!(content.contains("agent_id"), "{content}");
    }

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
    fn skill_instructions_injected_when_first_message_is_system_without_skills_marker() {
        // UI shape: a scratchpad system message leads the conversation without
        // a `[Skills]` marker; injection must still happen.
        let messages = vec![json!({"role": "system", "content": "scratchpad notes"})];
        assert!(should_prepend_skill_instructions(
            true,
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
