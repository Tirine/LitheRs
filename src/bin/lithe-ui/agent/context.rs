use crate::*;

impl LitheApp {
    pub(crate) fn run_turn(&mut self, prompt: String) {
        // A fresh turn invalidates the previous agent run's outcome.
        self.timeline.outcome = None;
        self.messages.push(Message {
            role:       "user".to_string(),
            content:    prompt.clone(),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
        self.push_assistant_placeholder();
        self.mark_messages_changed();
        self.loading = true;
        self.run_stopped = false;

        match self.mode {
            Mode::Chat => {
                let body = self.build_chat_body(&prompt);
                self.active_run_session = self.current_session_id.clone();
                let abort = self.session.send_on(&self.runtime.handle().clone(), body);
                self.active_abort = Some(abort);
            },
            Mode::Agent => {
                let messages = self.agent_request_messages(&prompt);
                self.pending_tool_calls.clear();
                self.spawn_agent_run(messages);
            },
        }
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
            .take(self.conversation_len_before_placeholder())
            .filter(|m| !m.content.is_empty())
            .map(|m| json!({"role": m.role, "content": m.content}))
            .collect();
        messages.push(json!({"role": "user", "content": prompt}));
        if let Some(system) = self.scratchpad_system_message() {
            messages.insert(0, system);
        }
        messages
    }

    /// Append the empty trailing assistant message the stream/agent fills in.
    /// The request builders exclude it via
    /// `conversation_len_before_placeholder` (L23).
    pub(crate) fn push_assistant_placeholder(&mut self) {
        self.messages.push(Message {
            role:       "assistant".to_string(),
            content:    String::new(),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
    }

    /// Number of messages before the trailing assistant placeholder (L20).
    fn conversation_len_before_placeholder(&self) -> usize { self.messages.len().saturating_sub(1) }

    /// Snippet for the "+ File" context button: the open file's path.
    pub(crate) fn file_context_snippet(&self) -> Option<String> {
        self.editor
            .open_file
            .as_ref()
            .map(|p| format!("[file: {p}]"))
    }

    /// Snippet for the "+ Directory" context button: the open file's parent
    /// directory, falling back to the workspace root when no file is open.
    pub(crate) fn directory_context_snippet(&self) -> String {
        if let Some(path) = &self.editor.open_file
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
        let sel = self.editor.selection.as_ref()?.trim();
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
