use crate::*;

impl LitheApp {
    pub(crate) fn run_turn(&mut self, prompt: String) {
        // A fresh turn invalidates the previous agent run's outcome.
        self.last_agent_outcome = None;
        self.messages.push(Message {
            role:       "user".to_string(),
            content:    prompt.clone(),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
        self.messages.push(Message {
            role:       "assistant".to_string(),
            content:    String::new(),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
        self.mark_messages_changed();
        self.loading = true;
        self.run_stopped = false;

        let abort = match self.mode {
            Mode::Chat => {
                let body = self.build_chat_body(&prompt);
                self.session.send_on(&self.runtime.handle().clone(), body)
            },
            Mode::Agent => {
                let messages = self.agent_request_messages(&prompt);
                let model = if self.model == DEFAULT_MODEL {
                    "any".to_string()
                } else {
                    self.model.clone()
                };
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                self.agent_events.clear();
                self.pending_tool_calls.clear();
                let cancel = tokio_util::sync::CancellationToken::new();
                self.active_cancel = Some(cancel.clone());
                self.agent_events_rx = Some(rx);
                self.session.run_agent_on_with_events(
                    &self.runtime.handle().clone(),
                    Arc::new(self.agent_state.lock().unwrap().clone()),
                    messages,
                    model,
                    self.max_agent_iterations,
                    AgentRunOptions {
                        events:           Some(tx),
                        reasoning_effort: self.reasoning_effort.clone(),
                        cancel:           Some(cancel),
                    },
                )
            },
        };
        self.active_abort = Some(abort);
    }

    /// System-context message carrying the scratchpad notes, when enabled and
    /// non-empty (69.3).
    pub(crate) fn scratchpad_system_message(&self) -> Option<Value> {
        if self.include_scratchpad_in_context {
            let notes = self.scratchpad.trim();
            if !notes.is_empty() {
                return Some(json!({"role": "system", "content": notes}));
            }
        }
        None
    }

    /// Build the agent-mode request messages from the visible conversation plus
    /// the new prompt, optionally prefixing the scratchpad as system context.
    pub(crate) fn agent_request_messages(&self, prompt: &str) -> Vec<Value> {
        let mut messages: Vec<Value> = self
            .messages
            .iter()
            .take(self.messages.len().saturating_sub(1))
            .filter(|m| !m.content.is_empty())
            .map(|m| json!({"role": m.role, "content": m.content}))
            .collect();
        messages.push(json!({"role": "user", "content": prompt}));
        if let Some(system) = self.scratchpad_system_message() {
            messages.insert(0, system);
        }
        messages
    }

    /// Snippet for the "+ File" context button: the open file's path.
    pub(crate) fn file_context_snippet(&self) -> Option<String> {
        self.open_file.as_ref().map(|p| format!("[file: {p}]"))
    }

    /// Snippet for the "+ Directory" context button: the open file's parent
    /// directory, falling back to the workspace root when no file is open.
    pub(crate) fn directory_context_snippet(&self) -> String {
        if let Some(path) = &self.open_file
            && let Some(parent) = std::path::Path::new(path).parent()
            && !parent.as_os_str().is_empty()
        {
            return format!("[directory: {}]", parent.display());
        }
        let root = self.agent_state.lock().unwrap().workspace_root.clone();
        format!("[directory: {}]", root.display())
    }

    /// Snippet for the "+ Selection" context button: the live editor
    /// selection, wrapped in a code block and truncated to a bound.
    pub(crate) fn selection_context_snippet(&self) -> Option<String> {
        let sel = self.editor_selection.as_ref()?.trim();
        if sel.is_empty() {
            return None;
        }
        let sel = truncate_chars(sel, SELECTION_CONTEXT_MAX_LEN);
        Some(format!("[selection]\n```\n{sel}\n```"))
    }

    /// Append a context snippet to the draft input.
    pub(crate) fn append_context(&mut self, snippet: String) {
        if self.input.is_empty() {
            self.input = snippet;
        } else {
            self.input.push('\n');
            self.input.push_str(&snippet);
        }
    }

    /// Build the chat-mode request body: the user prompt (streaming), the
    /// selected model when not mix mode, and the per-run reasoning-effort
    /// override when one is set (client-set, so it wins over config injection).
    pub(crate) fn build_chat_body(&self, prompt: &str) -> Value {
        let mut body = json!({
            "stream": true,
            "messages": [{"role": "user", "content": prompt}]
        });
        if self.model != DEFAULT_MODEL {
            body["model"] = json!(self.model);
        }
        if let Some(effort) = &self.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
        }
        body
    }
}
