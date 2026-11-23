use {crate::*, lithe_rs::proxy::panels};

impl LitheApp {
    /// Drain the output channel non-blockingly. Returns true when the current
    /// turn finished (either `[DONE]` or a terminal chunk).
    pub(crate) fn poll_output_events(&mut self) -> bool {
        let mut finished = false;
        while let Ok(chunk) = self.session.output.try_recv() {
            let text = String::from_utf8_lossy(&chunk).into_owned();
            for line in text.lines() {
                let Some(val) = decode_sse_line(line, &mut finished) else {
                    continue;
                };
                self.capture_agent_meta(&val);
                if self.apply_response_deltas(&val) {
                    finished = true;
                }
            }
        }
        finished
    }

    /// Decode one SSE line into an event value. `[DONE]` sets `finished`;
    /// blank lines and invalid JSON return `None` (L24).
    fn capture_agent_meta(&mut self, val: &serde_json::Value) {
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
    }

    /// Apply content/reasoning/tool-call deltas to the trailing assistant
    /// placeholder. Returns true when the chunk is terminal (L24).
    fn apply_response_deltas(&mut self, val: &serde_json::Value) -> bool {
        let mut acc = lithe_rs::proxy::delta::AssistantDeltas::default();
        let terminal = lithe_rs::proxy::delta::apply_response_chunk(&mut acc, val);
        if (!acc.content.is_empty() || !acc.reasoning.is_empty() || !acc.tool_calls.is_empty())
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
        terminal
    }
}

/// Decode one SSE line into an event value. `[DONE]` sets `finished`; blank
/// lines and invalid JSON return `None` (L24).
fn decode_sse_line(line: &str, finished: &mut bool) -> Option<serde_json::Value> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let data = line.strip_prefix("data: ").unwrap_or(line);
    if data == "[DONE]" {
        *finished = true;
        return None;
    }
    serde_json::from_str::<serde_json::Value>(data).ok()
}

impl LitheApp {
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
        self.drain_watcher_events();
        self.apply_workspace_scan_if_ready();
        self.sync_workspace_scan();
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

    /// Drain file-watcher events and, after the quiet window, request one
    /// workspace scan (76.1). Reuses the poll's guards: visible panel and no
    /// scan already running. Events inside `.git` are ignored so the app's
    /// own git subprocesses cannot keep re-triggering scans.
    fn drain_watcher_events(&mut self) {
        let mut got_event = false;
        if let Some(rx) = &self.workspace.watcher_rx {
            while let Ok(ev) = rx.try_recv() {
                if watcher_event_relevant(&ev) {
                    got_event = true;
                }
            }
        }
        if got_event {
            self.workspace.watcher_debounce.note_event();
        }
        if !self.workspace.watcher_debounce.fire_if_quiet() {
            return;
        }
        if self.panel_visibility.is_visible(panels::Panel::Workspace) && self.workspace.rx.is_none()
        {
            self.request_workspace_refresh();
        }
    }

    /// Refresh the pending-send and automation lists at most once per second.
    fn refresh_scheduler_lists_if_due(&mut self) {
        if self.pending.last_refresh.elapsed()
            >= std::time::Duration::from_secs(UI_LISTS_REFRESH_INTERVAL_SECS)
        {
            self.refresh_pending_list();
            self.refresh_automations();
            self.pending.last_refresh = std::time::Instant::now();
        }
    }

    /// Apply a completed background workspace scan, then allow the next one.
    pub(crate) fn apply_workspace_scan_if_ready(&mut self) {
        if let Some((status, diffs)) = self.workspace.rx.as_mut().and_then(|rx| rx.try_recv().ok())
        {
            // Refresh the Arc snapshot the tree renders from (M11); without
            // this, scans updated `git_status` but never the entries map, so
            // markers stayed stale/empty.
            self.workspace.git_entries = Arc::new(status.entries.clone());
            self.workspace.git_status = status;
            self.workspace.diffs = diffs;
            self.workspace.rx = None;

            // Optional OS notification when the scan found changes, unless the
            // app itself wrote files moments ago (self-save noise; 76.2).
            let changed = self
                .workspace
                .git_status
                .entries
                .values()
                .filter(|s| !s.is_clean())
                .count();
            let self_write_recent = matches!(
                self.workspace.last_self_write_at,
                Some(w) if w.elapsed() < SELF_WRITE_SUPPRESS_WINDOW
            );
            if self.notify_os_on_change && changed > 0 && !self_write_recent {
                let body = format!(
                    "{changed} file(s) changed in {}",
                    self.workspace.root.display()
                );
                if let Err(e) = notify_rust::Notification::new()
                    .summary("Workspace changed")
                    .body(&body)
                    .show()
                {
                    tracing::warn!(%e, "OS notification failed");
                }
            }
        }
    }

    /// Unstage paths (git restore --staged) and, in the same background task,
    /// re-run the workspace scan so the tree/diffs update after the index
    /// change — never before it (R15: subprocess work stays off the UI
    /// thread).
    pub(crate) fn unstage_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() || self.workspace.rx.is_some() {
            return;
        }
        let workspace_root = self.workspace.root.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.workspace.rx = Some(rx);
        self.runtime.handle().spawn_blocking(move || {
            let _ = std::process::Command::new("git")
                .arg("-C")
                .arg(&workspace_root)
                .args(["restore", "--staged", "--"])
                .args(paths.iter())
                .status();
            let status = lithe_rs::proxy::agent::git_status::worktree_status(&workspace_root);
            let diffs = lithe_rs::proxy::agent::git_status::worktree_diffs(&workspace_root);
            let _ = tx.send((status, diffs));
        });
    }

    /// Start a background workspace scan when the panel is visible: either
    /// because it just opened (immediate, same work as the refresh button) or
    /// because the poll interval elapsed (L18).
    fn sync_workspace_scan(&mut self) {
        let visible = self.panel_visibility.is_visible(panels::Panel::Workspace);
        if visible && !self.workspace.was_visible {
            self.workspace.next_scan_at = std::time::Instant::now();
        }
        self.workspace.was_visible = visible;
        self.maybe_start_workspace_scan();
    }

    /// Kick off a background workspace scan when the panel is visible, the
    /// interval elapsed, and no scan is running. The interval is read from
    /// config only when a scan is due, not every frame (L18).
    fn maybe_start_workspace_scan(&mut self) {
        if !self.panel_visibility.is_visible(panels::Panel::Workspace)
            || self.workspace.rx.is_some()
        {
            return;
        }
        if self.workspace.next_scan_at > std::time::Instant::now() {
            return;
        }
        let interval = self
            .state
            .0
            .config
            .read()
            .unwrap()
            .workspace_refresh_interval_secs;
        self.request_workspace_refresh();
        self.workspace.next_scan_at =
            std::time::Instant::now() + std::time::Duration::from_secs_f32(interval);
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
