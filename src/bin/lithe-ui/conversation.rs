use crate::*;

impl LitheApp {
    pub(crate) fn save_history(&mut self) {
        let Some(id) = self.current_session_id.clone() else {
            return;
        };
        let msgs: Vec<SessionMessage> = self.messages.iter().map(SessionMessage::from).collect();
        self.store.save(&id, &msgs);
        if self.scratchpad_dirty {
            self.store.save_scratchpad(&id, &self.scratchpad);
            self.scratchpad_dirty = false;
        }
    }

    /// OpenAI-style message values for the visible conversation, used for
    /// token estimation and manual summarization.
    pub(crate) fn conversation_messages(&self) -> Vec<serde_json::Value> {
        self.messages
            .iter()
            .map(|m| serde_json::to_value(SessionMessage::from(m)).unwrap())
            .collect()
    }

    /// Token estimate for the current conversation, recomputed only when the
    /// messages changed since the last frame (R14). Serializing the whole
    /// conversation every frame is wasteful; the version gate keeps it cheap.
    pub(crate) fn conversation_tokens(&mut self) -> u64 {
        if self.cached_token_estimate_version != self.messages_version {
            let msgs = self.conversation_messages();
            self.cached_token_estimate = lithe_proxy::proxy::estimate_messages_tokens(&msgs);
            self.cached_token_estimate_version = self.messages_version;
        }
        self.cached_token_estimate
    }

    /// Estimate tokens for the pending turn: the current conversation plus the
    /// draft input (and any injected scratchpad context), via the proxy's
    /// estimate path (70.3).
    pub(crate) fn pending_turn_token_estimate(&self) -> u64 {
        let mut msgs = self.conversation_messages();
        if !self.input.trim().is_empty() {
            msgs.push(json!({"role": "user", "content": self.input}));
        }
        if let Some(system) = self.scratchpad_system_message() {
            msgs.insert(0, system);
        }
        lithe_proxy::proxy::estimate_messages_tokens(&msgs)
    }

    /// Bump the message version so cached per-frame values are recomputed.
    pub(crate) fn mark_messages_changed(&mut self) {
        self.messages_version = self.messages_version.wrapping_add(1);
    }

    /// Render `text`, turning file/line references into clickable links that
    /// request opening the file via `open_requested` (deferred because callers
    /// often hold a borrow of `self`).
    pub(crate) fn render_text_with_references(
        &self,
        ui: &mut egui::Ui,
        text: &str,
        open_requested: &mut Option<FileReference>,
    ) {
        let root = self.agent_state.lock().unwrap().workspace_root.clone();
        let key = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            root.hash(&mut hasher);
            text.hash(&mut hasher);
            hasher.finish()
        };
        let refs = {
            let mut cache = self.reference_cache.borrow_mut();
            if cache.len() >= REFERENCE_CACHE_MAX {
                cache.clear();
            }
            cache
                .entry(key)
                .or_insert_with(|| std::sync::Arc::new(find_file_references(text, &root)))
                .clone()
        };
        if refs.is_empty() {
            ui.label(text);
            return;
        }
        let mut cursor = 0usize;
        for r in refs.iter() {
            if r.start > cursor {
                ui.label(&text[cursor..r.start]);
            }
            if ui
                .link(&text[r.start..r.end])
                .on_hover_text("Open in editor")
                .clicked()
            {
                *open_requested = Some(r.clone());
            }
            cursor = r.end;
        }
        if cursor < text.len() {
            ui.label(&text[cursor..]);
        }
    }

    /// Persist current session and load another one (lazily: only the selected
    /// session's messages are loaded).
    pub(crate) fn switch_session(&mut self, id: &str) {
        if self.current_session_id.as_deref() == Some(id) {
            return;
        }
        self.save_history();
        self.messages = self.store.load(id).into_iter().map(Message::from).collect();
        self.mark_messages_changed();
        self.visible = self.messages.len().min(self.visible_messages);
        self.current_session_id = Some(id.to_string());
        self.scratchpad = self.store.load_scratchpad(id);
        self.scratchpad_dirty = false;
        self.clear_search();
    }

    /// Recompute which messages match the search query.
    pub(crate) fn recompute_search(&mut self) {
        if self.search_query.trim().is_empty() {
            self.search_results.clear();
            self.current_match = None;
            return;
        }
        let contents: Vec<String> = self.messages.iter().map(|m| m.content.clone()).collect();
        self.search_results = lithe_proxy::proxy::search::find_matching_indices(
            &contents,
            &self.search_query,
            self.search_regex,
        )
        .into_iter()
        .collect();
        if self.search_results.is_empty() {
            self.current_match = None;
        } else {
            let idx = self
                .current_match
                .unwrap_or(0)
                .min(self.search_results.len() - 1);
            self.current_match = Some(idx);
            self.reveal_message(self.search_results[idx]);
        }
    }

    /// Clear all search state.
    pub(crate) fn clear_search(&mut self) {
        self.search_results.clear();
        self.current_match = None;
        self.need_scroll_to = None;
    }

    /// Ensure `index` is inside the visible message window, then scroll to it.
    pub(crate) fn reveal_message(&mut self, index: usize) {
        let needed = self.messages.len().min(self.visible_messages);
        if index >= needed {
            self.visible = index + 1;
        }
        self.need_scroll_to = Some(index);
    }

    /// Move the current match by `delta` (+1/-1), wrapping around.
    pub(crate) fn step_search(&mut self, delta: isize) {
        if self.search_results.is_empty() {
            return;
        }
        let len = self.search_results.len() as isize;
        let cur = self.current_match.unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(len) as usize;
        self.current_match = Some(next);
        self.reveal_message(self.search_results[next]);
    }

    /// Recompute global (cross-session) search results on demand.
    pub(crate) fn recompute_global_search(&mut self) {
        if self.global_search_query.trim().is_empty() {
            self.global_search_hits.clear();
            return;
        }
        let metas = self.store.list();
        let mut sessions: Vec<(String, String, Vec<String>)> = Vec::new();
        for meta in metas {
            let messages: Vec<String> = self
                .store
                .load(&meta.id)
                .into_iter()
                .map(|m| m.content)
                .collect();
            sessions.push((meta.id, meta.title, messages));
        }
        self.global_search_hits = lithe_proxy::proxy::search::find_global_hits(
            &sessions,
            &self.global_search_query,
            self.global_search_regex,
            MAX_GLOBAL_SEARCH_HITS,
        );
    }

    /// Open the session and scroll to the message of a global hit.
    pub(crate) fn jump_to_global_hit(&mut self, hit: &lithe_proxy::proxy::search::GlobalHit) {
        if self.current_session_id.as_deref() != Some(&hit.session_id) {
            self.switch_session(&hit.session_id);
        }
        self.reveal_message(hit.message_index);
    }

    pub(crate) fn conversation_search_bar(&mut self, ui: &mut egui::Ui) {
        // In-conversation search bar.
        ui.horizontal(|ui| {
            ui.label("Search:");
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text("find in this conversation")
                    .desired_width(180.0),
            );
            if resp.changed() {
                self.recompute_search();
            }
            if ui.checkbox(&mut self.search_regex, "Regex").changed() {
                self.recompute_search();
            }
            if !self.search_results.is_empty() {
                let cur = self.current_match.unwrap_or(0);
                ui.label(format!("{}/{}", cur + 1, self.search_results.len()));
                if ui.small_button("↑").clicked() {
                    self.step_search(-1);
                }
                if ui.small_button("↓").clicked() {
                    self.step_search(1);
                }
            } else if !self.search_query.trim().is_empty() {
                ui.weak("no matches");
            }
            if !self.search_query.trim().is_empty() && ui.small_button("✕").clicked() {
                self.search_query.clear();
                self.clear_search();
            }
        });
    }

    pub(crate) fn message_list(&mut self, ui: &mut egui::Ui) {
        // Message list.
        let mut retry_requested = false;
        let mut tool_retry_requested: Option<String> = None;
        let mut open_requested: Option<FileReference> = None;
        let scroll_target = self.need_scroll_to.take();
        let search_active = !self.search_query.trim().is_empty() && !self.search_results.is_empty();
        let scroll_out = egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(ui.available_height() - MESSAGE_LIST_BOTTOM_RESERVE)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if self.visible > self.visible_messages && ui.button("Hide older").clicked() {
                        self.visible = lithe_proxy::proxy::paging::page_collapse(
                            self.visible,
                            self.visible_messages,
                            self.messages.len(),
                        );
                    }
                    if self.messages.len() > self.visible
                        && ui
                            .button(format!(
                                "See older… ({} more)",
                                self.messages.len() - self.visible
                            ))
                            .clicked()
                    {
                        self.visible = lithe_proxy::proxy::paging::page_more(
                            self.visible,
                            self.show_more_increment,
                            self.messages.len(),
                        );
                    }
                    ui.separator();
                    if ui.button("Summarize").clicked() {
                        let msgs = self.conversation_messages();
                        let window_size = self
                            .state
                            .0
                            .config
                            .read()
                            .unwrap()
                            .context_buffer_size_turns;
                        let budget = self
                            .state
                            .0
                            .router()
                            .min_response_context_any()
                            .unwrap_or(DEFAULT_COMPACTOR_BUDGET);
                        let preview = lithe_proxy::proxy::compaction::buffer_preview(
                            &msgs,
                            window_size,
                            budget,
                        );
                        self.summarize_preview = Some((preview, window_size));
                    }
                });
                if let Some((preview, _turns)) = self.summarize_preview {
                    ui.add_space(4.0);
                    ui.group(|ui| {
                        ui.label(format!(
                            "Preview: Head: {} msgs | Summarized: {} msgs | Retained: {} msgs",
                            preview.head, preview.history, preview.tail
                        ));
                        ui.horizontal(|ui| {
                            if preview.history == 0 {
                                ui.weak("nothing to summarize");
                                if ui.button("Close").clicked() {
                                    self.summarize_preview = None;
                                }
                            } else {
                                if ui.button("Apply").clicked() {
                                    self.start_summarize();
                                }
                                if ui.button("Cancel").clicked() {
                                    self.summarize_preview = None;
                                }
                            }
                        });
                    });
                }
                ui.add_space(4.0);
                let start =
                    lithe_proxy::proxy::paging::visible_start(self.visible, self.messages.len());
                // Reasoning-block toggle clicks are collected here and applied
                // after the loop, since the loop borrows `self.messages`.
                let mut thinking_toggles: Vec<(usize, bool)> = Vec::new();
                for (i, msg) in self.messages[start..].iter().enumerate() {
                    let index = start + i;
                    let is_match = search_active && self.search_results.contains(&index);
                    let is_current = self
                        .current_match
                        .map(|c| self.search_results.get(c) == Some(&index))
                        .unwrap_or(false);
                    let group_resp = ui.push_id(index, |ui| {
                        ui.group(|ui| {
                            // Fill the pane so wrapped text tracks the real
                            // available width (side panels open/closed and
                            // resized) instead of the group collapsing to its
                            // content width and wrapping early.
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.strong(&msg.role);
                                if ui.small_button("Copy").clicked() {
                                    ui.ctx().copy_text(msg.content.clone());
                                }
                                // Retry regenerates the most recent completed
                                // assistant reply (re-runs its turn).
                                if !self.loading
                                    && msg.role == "assistant"
                                    && index == self.messages.len() - 1
                                    && ui.small_button("Retry").clicked()
                                {
                                    retry_requested = true;
                                }
                            });
                            if self.show_reasoning
                                && let Some(reasoning) = &msg.reasoning
                            {
                                let is_streaming = self.loading
                                    && index == self.messages.len() - 1
                                    && msg.role == "assistant";
                                if let Some(now_open) = render_reasoning_block(
                                    ui,
                                    is_streaming,
                                    self.auto_fold_reasoning,
                                    self.expanded_thinking.contains(&index),
                                    reasoning,
                                ) {
                                    thinking_toggles.push((index, now_open));
                                }
                            }
                            if self.show_tool_calls && !msg.tool_calls.is_empty() {
                                ui.collapsing(format!("Tools ({})", msg.tool_calls.len()), |ui| {
                                    for call in &msg.tool_calls {
                                        let id = call["id"].as_str().unwrap_or("");
                                        let name = call["function"]["name"].as_str().unwrap_or("?");
                                        let arguments =
                                            call["function"]["arguments"].as_str().unwrap_or("");
                                        // Link-aware rendering: file/line paths
                                        // in the
                                        // call (and its result) open the editor
                                        // (69.2).
                                        self.render_text_with_references(
                                            ui,
                                            &format!("{name}({arguments})"),
                                            &mut open_requested,
                                        );
                                        if let Some(result) = call["result"].as_str() {
                                            let snippet =
                                                truncate_chars(result, TOOL_RESULT_SNIPPET_LEN);
                                            let is_error = result.trim_start().starts_with("Error");
                                            ui.horizontal(|ui| {
                                                self.render_text_with_references(
                                                    ui,
                                                    &format!("→ {snippet}"),
                                                    &mut open_requested,
                                                );
                                                // Per-step retry (70.2): resume
                                                // from just before this failed
                                                // tool call.
                                                if is_error
                                                    && !self.loading
                                                    && !id.is_empty()
                                                    && ui.small_button("Retry").clicked()
                                                {
                                                    tool_retry_requested = Some(id.to_string());
                                                }
                                            });
                                        }
                                    }
                                });
                            }
                            if is_match {
                                let ranges = lithe_proxy::proxy::search::match_ranges(
                                    &msg.content,
                                    &self.search_query,
                                    self.search_regex,
                                );
                                render_search_highlighted(ui, &msg.content, &ranges, is_current);
                            } else {
                                // Render content as markdown.
                                for block in markdown::parse(&msg.content) {
                                    match block {
                                        markdown::Block::Paragraph(spans) => {
                                            // Wrap at the full available width
                                            // so the
                                            // paragraph tracks the real pane
                                            // width
                                            // (side panels open/closed and
                                            // resized)
                                            // instead of the layout collapsing
                                            // toward
                                            // content. `with_layout` only
                                            // claims the
                                            // height the text actually uses.
                                            ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Min)
                                                    .with_main_wrap(true),
                                                |ui| {
                                                    for span in spans {
                                                        match span {
                                                            markdown::Span::Text(t) => {
                                                                self.render_text_with_references(
                                                                    ui,
                                                                    &t,
                                                                    &mut open_requested,
                                                                );
                                                            },
                                                            markdown::Span::InlineCode(c) => {
                                                                ui.code(c);
                                                            },
                                                            markdown::Span::Bold(b) => {
                                                                ui.strong(b);
                                                            },
                                                        }
                                                    }
                                                },
                                            );
                                        },
                                        markdown::Block::CodeBlock { lang, code } => {
                                            ui.add_space(4.0);
                                            ui.group(|ui| {
                                                ui.horizontal(|ui| {
                                                    let label = if lang.is_empty() {
                                                        "text"
                                                    } else {
                                                        &lang
                                                    };
                                                    ui.weak(format!("lang: {label}"));
                                                    if ui.button("Copy").clicked() {
                                                        ui.ctx().copy_text(code.clone());
                                                    }
                                                });
                                                ui.add(
                                                    egui::TextEdit::multiline(&mut code.as_str())
                                                        .code_editor()
                                                        .desired_width(f32::INFINITY),
                                                );
                                            });
                                            ui.add_space(4.0);
                                        },
                                        markdown::Block::ListItem(item) => {
                                            // Wrap at the pane width like a
                                            // paragraph; a flat `ui.label`
                                            // keeps its natural width and
                                            // widens the scroll content.
                                            ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Min)
                                                    .with_main_wrap(true),
                                                |ui| {
                                                    ui.label("•");
                                                    self.render_text_with_references(
                                                        ui,
                                                        &item,
                                                        &mut open_requested,
                                                    );
                                                },
                                            );
                                        },
                                    }
                                }
                            }
                        })
                    });
                    if scroll_target == Some(index) {
                        ui.scroll_to_rect(
                            group_resp.inner.response.rect,
                            Some(egui::Align::Center),
                        );
                    }
                    ui.add_space(4.0);
                }
                for (index, now_open) in thinking_toggles {
                    if now_open {
                        self.expanded_thinking.insert(index);
                    } else {
                        self.expanded_thinking.remove(&index);
                    }
                }
                if self.loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Thinking / streaming...");
                    });
                }
            });
        tracing::trace!(
            content_width = scroll_out.content_size.x,
            inner_width = scroll_out.inner_rect.width(),
            overflow = scroll_out.content_size.x - scroll_out.inner_rect.width(),
            "message_list scroll geometry"
        );

        if retry_requested {
            self.retry();
        }
        if let Some(call_id) = tool_retry_requested {
            self.retry_tool_step(&call_id);
        }
        if let Some(r) = open_requested {
            self.open_file_at(&r);
        }
    }

    pub(crate) fn agent_run_control(&mut self, ui: &mut egui::Ui) {
        // Agent run control: Continue after iteration cap, Try again after
        // error. Shown only when no run is active.
        if self.loading {
            if !self.queue.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "⏳ Queued: {} message(s) waiting for current turn to finish",
                        self.queue.len()
                    ));
                });
            }
        } else {
            match self.last_agent_outcome {
                Some(AgentOutcome::Cap) => {
                    ui.horizontal(|ui| {
                        ui.label("Agent hit its iteration cap.");
                        if ui.button("Continue").clicked() {
                            self.continue_agent();
                        }
                    });
                },
                Some(AgentOutcome::Error) => {
                    ui.horizontal(|ui| {
                        ui.label("Agent run errored.");
                        if ui
                            .button("Try again")
                            .on_hover_text("Re-run the whole last turn")
                            .clicked()
                        {
                            self.retry();
                        }
                        if self.last_agent_history.is_some()
                            && ui
                                .button("Resume")
                                .on_hover_text("Continue from the last completed step")
                                .clicked()
                        {
                            self.continue_agent();
                        }
                    });
                },
                None => {},
            }
        }
    }

    /// Live "Running tools" status row, shown outside the scrolling message
    /// list so it is always visible while a tool executes. Rows survive Stop
    /// and are marked interrupted so the user sees what was cut off (61.6).
    pub(crate) fn running_tools_view(&mut self, ui: &mut egui::Ui) {
        if self.pending_tool_calls.is_empty() {
            return;
        }
        ui.add_space(4.0);
        ui.group(|ui| {
            let (title, title_color) = if self.run_stopped {
                ("Stopped tools", egui::Color32::LIGHT_RED)
            } else {
                ("Running tools", egui::Color32::LIGHT_BLUE)
            };
            ui.colored_label(title_color, title);
            for (_call_id, call) in self.pending_tool_calls.iter() {
                let (badge, badge_color) = tool_badge(&call.name);
                ui.horizontal(|ui| {
                    ui.colored_label(badge_color, badge);
                    ui.monospace(format!("{}({})", call.name, call.arguments));
                    if call.interrupted {
                        ui.weak("(stopped)");
                    }
                });
            }
        });
    }

    pub(crate) fn pending_sends_view(&mut self, ui: &mut egui::Ui) {
        // Pending sends (send-later) and user queue overview.
        if !self.pending_list.is_empty() || !self.queue.is_empty() {
            ui.collapsing(
                format!("Pending ({})", self.pending_list.len() + self.queue.len()),
                |ui| {
                    let due = lithe_proxy::proxy::scheduler::now_secs();
                    let mut to_cancel: Option<String> = None;

                    for send in self.pending_list.clone() {
                        ui.horizontal(|ui| {
                            ui.label(lithe_proxy::proxy::scheduler::format_utc(send.due_at_secs));
                            let overdue = send.due_at_secs <= due;
                            ui.label(format!(
                                "{}{}",
                                if overdue { "⚠ " } else { "" },
                                send.message
                            ));
                            if ui.small_button("Cancel").clicked() {
                                to_cancel = Some(send.id.clone());
                            }
                        });
                    }
                    if let Some(id) = to_cancel {
                        self.cancel_pending_send(&id);
                    }

                    // User queue.
                    let mut queue_to_cancel: Option<usize> = None;
                    for (i, prompt) in self.queue.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label("Queued:");
                            ui.label(prompt);
                            if ui.small_button("Cancel").clicked() {
                                queue_to_cancel = Some(i);
                            }
                        });
                    }
                    if let Some(index) = queue_to_cancel {
                        self.queue.remove(index);
                    }
                },
            );
        }
    }
}

/// Render `content` with matched ranges highlighted. `is_current` uses a
/// stronger background for the active match.
fn render_search_highlighted(
    ui: &mut egui::Ui,
    content: &str,
    ranges: &[(usize, usize)],
    is_current: bool,
) {
    let bg = if is_current {
        SEARCH_CURRENT_BACKGROUND
    } else {
        SEARCH_MATCH_BACKGROUND
    };
    ui.horizontal_wrapped(|ui| {
        let mut cursor = 0;
        for &(s, e) in ranges {
            if s > cursor {
                ui.label(&content[cursor..s]);
            }
            if e > s {
                ui.label(egui::RichText::new(&content[s..e]).background_color(bg));
            }
            cursor = e;
        }
        if cursor < content.len() {
            ui.label(&content[cursor..]);
        }
    });
}

/// Render one message's Thinking block. While the trailing assistant message is
/// still streaming the block stays open so deltas are visible live; completed
/// messages fold to a summary line unless the user expanded them (or folding is
/// disabled). Returns `Some(now_open)` when this block's toggle was clicked
/// this frame, so the caller can mirror the new open state in its own expansion
/// tracking after the render pass (avoids mutating shared state mid-borrow).
fn render_reasoning_block(
    ui: &mut egui::Ui,
    is_streaming: bool,
    auto_fold: bool,
    user_expanded: bool,
    reasoning: &str,
) -> Option<bool> {
    let default_open = !auto_fold;
    let open = is_streaming || user_expanded || default_open;
    let id = ui.make_persistent_id("thinking");
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    );
    state.set_open(open);

    let header = if is_streaming {
        "Thinking…".to_string()
    } else {
        format!("Thinking · {}", reasoning_summary(reasoning))
    };
    let header_resp = state.show_header(ui, |ui| {
        ui.strong(header);
    });
    let (toggle_resp, _, _body) = header_resp.body(|ui| {
        ui.label(reasoning);
    });
    toggle_resp.clicked().then_some(!open)
}
