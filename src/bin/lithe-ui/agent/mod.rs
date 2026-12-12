use crate::*;

mod context;
mod events;

impl LitheApp {
    pub(crate) fn submit(&mut self) {
        let prompt = self.input.clone();
        if prompt.trim().is_empty() {
            return;
        }
        self.input.clear();
        self.queue
            .push_back(lithe_rs::utils::string::HybridString::from(prompt));
        self.drain_queue();
    }

    /// Inject the draft into the running turn (Alt+Enter). In agent mode the
    /// message is pushed to the live loop and shown in the conversation
    /// immediately; otherwise it behaves like a normal send.
    pub(crate) fn steer(&mut self) {
        let prompt = self.input.clone();
        if prompt.trim().is_empty() {
            return;
        }
        self.input.clear();
        let Some(tx) = self.active_steer_tx.clone() else {
            self.queue
                .push_back(lithe_rs::utils::string::HybridString::from(prompt));
            self.drain_queue();
            return;
        };
        // Insert before the trailing assistant placeholder so the transcript
        // reads user → steer → answer, in chronological order.
        let idx = self
            .messages
            .iter()
            .rposition(|m| m.role == "assistant" && m.content.is_empty())
            .unwrap_or(self.messages.len());
        self.messages.insert(
            idx,
            Message {
                role:       "user".to_string(),
                content:    prompt.clone(),
                reasoning:  None,
                tool_calls: Vec::new(),
            },
        );
        self.mark_messages_changed();
        self.save_history();
        let _ = tx.send(prompt);
    }

    /// Re-run the last user turn: drop the trailing assistant response (and
    /// any system messages after the last user prompt), then resend that
    /// prompt through the normal submit path.
    pub(crate) fn retry(&mut self) {
        if self.loading {
            return;
        }
        let snapshot: Vec<(String, String)> = self
            .messages
            .iter()
            .map(|m| (m.role.clone(), m.content.clone()))
            .collect();
        let Some((prefix, prompt)) = lithe_rs::proxy::retry::retry_target(&snapshot) else {
            return;
        };
        self.messages.truncate(prefix);
        self.mark_messages_changed();
        self.save_history();
        self.run_turn(prompt);
    }

    /// Resume the agent run from the preserved history of the last capped run,
    /// with a fresh iteration budget. The history (assistant messages and tool
    /// results) came from the `_lithe_agent` meta field of the previous run.
    pub(crate) fn continue_agent(&mut self) {
        if self.loading {
            return;
        }
        let Some(history) = self.timeline.history.take() else {
            return;
        };
        self.resume_agent(history);
    }

    /// Retry a specific failed tool step: resume the agent from the history
    /// truncated to just before the assistant message that issued that tool
    /// call, so the model re-attempts it with prior context intact (70.2).
    pub(crate) fn retry_tool_step(&mut self, call_id: &str) {
        if self.loading {
            return;
        }
        let Some(history) = self.timeline.history.take() else {
            return;
        };
        let Some(history) = truncated_history_for_retry(&history, call_id) else {
            return;
        };
        self.resume_agent(history);
    }

    /// Spawn a fresh agent run from a preserved (or truncated) history, with
    /// the scratchpad prefix, an appended assistant placeholder, and a fresh
    /// iteration budget.
    pub(crate) fn resume_agent(&mut self, mut history: Vec<Value>) {
        if let Some(system) = self.scratchpad_system_message() {
            history.insert(0, system);
        }
        self.push_assistant_placeholder();
        self.mark_messages_changed();
        self.loading = true;
        self.run_stopped = false;
        // Keep pending (and interrupted) tool rows from the previous leg; a
        // fresh call in this continuation adds its own row.
        self.spawn_agent_run(history);
    }

    /// Resolve the routing model: mix mode sends no explicit model
    /// (`"any"`), otherwise the selected model id (M2).
    pub(crate) fn effective_model(&self) -> String {
        if self.model == DEFAULT_MODEL {
            "any".to_string()
        } else {
            self.model.clone()
        }
    }

    /// Start an agent run against `messages` with the shared plumbing: event
    /// channel, cancellation token, and active-abort tracking (M1). When a
    /// named agent is selected (Phase 79), its model override, skills, tools,
    /// system prompt, and claim identity are applied to the run.
    fn spawn_agent_run(&mut self, mut messages: Vec<Value>) {
        let mut model = self.effective_model();
        let mut run_state = self.agent_state.lock().unwrap().clone();
        let mut agent_id = None;
        if let Some(def) = self.selected_agent_def() {
            def.apply_to(&mut run_state);
            agent_id = Some(def.id.clone());
            if let Some(m) = &def.model {
                model = m.clone();
            }
            if let Some(prompt) = &def.system_prompt {
                messages.insert(0, json!({"role": "system", "content": prompt}));
            }
        }
        // Session-level restriction composes with the agent profile by
        // intersection: a session can only narrow the profile's tool set,
        // never re-add a tool the profile excluded (and delays the same way
        // when no profile is selected).
        if let Some(session_tools) = &self.session_tools {
            run_state.intersect_tools(session_tools);
        }
        self.active_run_session = self.current_session_id.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.timeline.events.clear();
        let cancel = tokio_util::sync::CancellationToken::new();
        self.active_cancel = Some(cancel.clone());
        self.timeline.rx = Some(rx);
        let (steer_tx, steer_rx) = tokio::sync::mpsc::unbounded_channel();
        self.active_steer_tx = Some(steer_tx);
        let abort = self.session.run_agent_on_with_events(
            &self.runtime.handle().clone(),
            Arc::new(run_state),
            messages,
            model,
            self.max_agent_iterations,
            AgentRunOptions {
                events:           Some(tx),
                reasoning_effort: self.reasoning_effort.clone(),
                cancel:           Some(cancel),
                steer:            Some(steer_rx),
                agent_id:         agent_id.clone(),
                session_id:       Some(crate::types::fresh_session_id(
                    agent_id.as_deref().unwrap_or("default"),
                )),
                board_store:      Some(lithe_rs::persist::BoardStore::new(
                    self.workspace.root.clone(),
                )),
            },
        );
        self.active_abort = Some(abort);
    }

    pub(crate) fn stop(&mut self) {
        if let Some(cancel) = &self.active_cancel {
            cancel.cancel();
        }
        self.active_run_session = None;
        if let Some(abort) = self.active_abort.take() {
            abort.abort();
        }
        self.active_steer_tx = None;
        self.run_stopped = true;
        // Keep started-but-unfinished tool calls visible, marked interrupted,
        // so the user sees what Stop cut off instead of it silently
        // disappearing. Late Finished events are dropped by
        // `record_agent_tool_step` while `run_stopped` is set, so these
        // rows stay interrupted.
        for call in self.pending_tool_calls.values_mut() {
            call.interrupted = true;
        }
        self.loading = false;
        self.drain_queue();
    }

    pub(crate) fn finish_turn(&mut self) {
        self.loading = false;
        self.active_run_session = None;
        self.active_abort = None;
        self.active_cancel = None;
        self.active_steer_tx = None;
        // Surface which deployment served this turn (routing visibility).
        let route_model = if self.model == DEFAULT_MODEL {
            "any"
        } else {
            &self.model
        };
        self.last_served = self.state.0.router().last_served(route_model);
        self.save_history();

        // Debug: summarize reasoning presence on the last assistant message.
        if let Some(last) = self.messages.last()
            && last.role == "assistant"
        {
            tracing::debug!(
                role = %last.role,
                has_reasoning = last.reasoning.is_some(),
                reasoning_len = last.reasoning.as_ref().map_or(0, String::len),
                "turn assistant message"
            );
        }

        if !self.search.query.trim().is_empty() {
            self.recompute_search();
        }
        self.drain_queue();
    }

    pub(crate) fn start_summarize(&mut self) {
        self.summarize_preview = None;
        self.summarize_status.clear();
        let msgs = self.conversation_messages();
        let body = serde_json::json!({"messages": msgs});
        let tokens = lithe_rs::proxy::estimate_messages_tokens(&msgs);
        let state = self.state.0.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.summarize_rx = Some(rx);
        self.runtime.handle().spawn(async move {
            let result = lithe_rs::proxy::compaction::compact_history(
                &state,
                &body,
                tokens,
                "manual-summary",
            )
            .await;
            let outcome = match result {
                Ok(rebuilt) => {
                    let msgs = rebuilt["messages"].as_array().cloned().unwrap_or_default();
                    SummarizeOutcome::Done(msgs)
                },
                Err(e) => SummarizeOutcome::Failed(format!("compaction failed: {:?}", e)),
            };
            let _ = tx.send(outcome);
        });
    }
}
