use {crate::*, lithe_rs::proxy::panels};

impl LitheApp {
    /// Drain the output channel non-blockingly. Returns true when the current
    /// turn finished (either `[DONE]` or a terminal chunk).
    pub(crate) fn poll_output_events(&mut self) -> bool {
        let mut finished = false;
        while let Ok(chunk) = self.session.output.try_recv() {
            let text = String::from_utf8_lossy(&chunk).into_owned();
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let data = line.strip_prefix("data: ").unwrap_or(line);
                if data == "[DONE]" {
                    finished = true;
                    continue;
                }
                let Ok(val) = serde_json::from_str::<serde_json::Value>(data) else {
                    continue;
                };
                // Capture agent-run outcome metadata (cap vs error vs ok) plus
                // the preserved message history for Continue / Try again.
                if let Some(meta) = val.get("_lithe_agent") {
                    if let Some(outcome) = meta.get("outcome").and_then(|o| o.as_str()) {
                        self.timeline.outcome = AgentOutcome::from_meta(outcome);
                    }
                    if let Some(msgs) = meta.get("messages").and_then(|m| m.as_array()) {
                        self.timeline.history = Some(msgs.clone());
                    }
                }
                // Accumulate content and reasoning into the trailing assistant
                // placeholder (created in `submit`).
                let mut acc = lithe_rs::proxy::delta::AssistantDeltas::default();
                let terminal = lithe_rs::proxy::delta::apply_response_chunk(&mut acc, &val);
                if (!acc.content.is_empty()
                    || !acc.reasoning.is_empty()
                    || !acc.tool_calls.is_empty())
                    && let Some(last) = self.messages.last_mut()
                {
                    last.content.push_str(&acc.content);
                    last.tool_calls.append(&mut acc.tool_calls);
                    match &mut last.reasoning {
                        Some(r) => r.push_str(&acc.reasoning),
                        None if !acc.reasoning.is_empty() => {
                            last.reasoning = Some(acc.reasoning);
                        },
                        _ => {},
                    }
                    self.mark_messages_changed();
                }
                // Non-stream message/error chunks are terminal.
                if terminal {
                    finished = true;
                }
            }
        }
        finished
    }

    /// Start a background workspace git scan unless one is already running.
    /// Results are applied from `workspace_rx` in `drain_background`, keeping
    /// subprocess work off the UI thread (R15).
    pub(crate) fn request_workspace_refresh(&mut self) {
        if self.workspace.rx.is_some() {
            return;
        }
        let workspace_root = self.agent_state.lock().unwrap().workspace_root.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.workspace.rx = Some(rx);
        self.runtime.handle().spawn_blocking(move || {
            let status = lithe_rs::proxy::agent::git_status::worktree_status(&workspace_root);
            let diffs = lithe_rs::proxy::agent::git_status::worktree_diffs(&workspace_root);
            let _ = tx.send((status, diffs));
        });
    }

    /// Drain background channels (agent events, pending sends, automations)
    /// and refresh scheduler lists at most once per second (H3).
    pub(crate) fn drain_background(&mut self) {
        self.drain_agent_events();
        self.drain_pending_sends();
        self.drain_automations();
        self.drain_summarize();
        self.refresh_scheduler_lists_if_due();
        self.apply_workspace_scan_if_ready();
        self.maybe_start_workspace_scan();
    }

    /// Drain pending agent events into the inspector log and, when the
    /// tool-call view is enabled, surface completed tool steps into the
    /// conversation. Events are collected first so processing does not hold a
    /// borrow of `self` while mutating it.
    fn drain_agent_events(&mut self) {
        if let Some(rx) = &mut self.timeline.rx {
            let mut events = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
            for ev in &events {
                tracing::debug!(event = ?ev, "agent event");
                self.record_agent_tool_step(ev);
            }
            for ev in events {
                self.timeline.events.push_back(ev);
                if self.timeline.events.len() > MAX_EVENT_LOG_LEN {
                    self.timeline.events.pop_front();
                }
            }
        }
    }

    /// Drain due pending sends from the background scheduler.
    fn drain_pending_sends(&mut self) {
        if let Some(rx) = &mut self.pending.rx {
            while let Ok(send) = rx.try_recv() {
                self.pending.due.push_back(send);
            }
        }
        if !self.pending.due.is_empty() && !self.loading {
            self.drain_queue();
        }
    }

    /// Drain due automation runs from the background scheduler.
    fn drain_automations(&mut self) {
        if let Some(rx) = &mut self.automation.rx {
            while let Ok(run) = rx.try_recv() {
                self.automation.fire.push_back(run);
            }
        }
        while let Some(run) = self.automation.fire.pop_front() {
            self.fire_automation(run);
        }
    }

    /// Drain a manual summarize result (Phase 65.3).
    fn drain_summarize(&mut self) {
        if let Some(rx) = &mut self.summarize_rx
            && let Ok(outcome) = rx.try_recv()
        {
            self.summarize_rx = None;
            match outcome {
                SummarizeOutcome::Done(msgs) => {
                    self.messages = msgs
                        .iter()
                        .map(|v| {
                            Message::from(
                                serde_json::from_value::<SessionMessage>(v.clone()).unwrap(),
                            )
                        })
                        .collect();
                    self.mark_messages_changed();
                    self.clear_search(); // stale match indices no longer apply
                    let retained = self.messages.len();
                    self.save_history();
                    self.summarize_status = format!("summarized; {retained} messages retained");
                },
                SummarizeOutcome::Failed(err) => {
                    self.summarize_status = format!("summarize failed: {err}");
                    tracing::error!(%err, "summarize failed");
                },
            }
        }
    }

    /// Refresh the pending-send and automation lists at most once per second.
    fn refresh_scheduler_lists_if_due(&mut self) {
        if self.pending.last_refresh.elapsed() >= std::time::Duration::from_secs(1) {
            self.refresh_pending_list();
            self.refresh_automations();
            self.pending.last_refresh = std::time::Instant::now();
        }
    }

    /// Apply a completed background workspace scan, then allow the next one.
    fn apply_workspace_scan_if_ready(&mut self) {
        if let Some((status, diffs)) = self.workspace.rx.as_mut().and_then(|rx| rx.try_recv().ok())
        {
            self.workspace.git_status = status;
            self.workspace.diffs = diffs;
            self.workspace.last_refresh = std::time::Instant::now();
            self.workspace.rx = None;
        }
    }

    /// Kick off a background workspace scan when the panel is visible, the
    /// interval elapsed, and no scan is running.
    fn maybe_start_workspace_scan(&mut self) {
        if self.panel_visibility.is_visible(panels::Panel::Workspace) && self.workspace.rx.is_none()
        {
            let interval = self
                .state
                .0
                .config
                .read()
                .unwrap()
                .workspace_refresh_interval_secs;
            if self.workspace.last_refresh.elapsed() >= std::time::Duration::from_secs(interval) {
                self.request_workspace_refresh();
            }
        }
    }

    /// Track started/tool tool calls so the live "Running tools" status row is
    /// always accurate, and surface a completed agent tool step into the
    /// trailing assistant message when the tool-call-in-conversation view is
    /// enabled. The pending map is maintained regardless of the conversation
    /// toggle; only the completed-step append is gated by it.
    pub(crate) fn record_agent_tool_step(&mut self, ev: &AgentEvent) {
        // An aborted run may still emit late events after Stop; drop them so
        // they can't land in the next turn's assistant message (61.6.3) or
        // un-interrupt an already-stopped row.
        if self.run_stopped {
            return;
        }
        match ev {
            AgentEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
            } => {
                self.pending_tool_calls.insert(
                    call_id.clone(),
                    PendingToolCall {
                        name:        name.clone(),
                        arguments:   arguments.clone(),
                        interrupted: false,
                    },
                );
            },
            AgentEvent::ToolCallFinished {
                call_id,
                name,
                result,
            } => {
                let call = self.pending_tool_calls.remove(call_id).unwrap_or_else(|| {
                    PendingToolCall {
                        name:        name.clone(),
                        arguments:   serde_json::Value::Null,
                        interrupted: false,
                    }
                });
                if self.show_tool_calls {
                    let step = build_tool_step(call_id, &call.name, &call.arguments, result);
                    if let Some(last) = self.messages.last_mut()
                        && last.role == "assistant"
                    {
                        last.tool_calls.push(step);
                        self.mark_messages_changed();
                    }
                }
            },
            _ => {},
        }
    }
}
