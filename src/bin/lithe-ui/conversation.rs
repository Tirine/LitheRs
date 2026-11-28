use {crate::*, std::fmt::Write as _};

/// Markdown heading font sizes: levels 1/2 get distinct sizes, 3+ share one.
const HEADING_SIZE_LEVEL_1: f32 = 20.0;
const HEADING_SIZE_LEVEL_2: f32 = 17.0;
const HEADING_SIZE_LEVEL_3_PLUS: f32 = 15.0;

/// Deferred actions collected while rendering messages, applied after the
/// render loop holds no borrows of `self` (H1).
#[derive(Default)]
struct MessageActions {
    retry_requested:      bool,
    tool_retry_requested: Option<String>,
    open_requested:       Option<FileReference>,
    thinking_toggles:     Vec<(usize, bool)>,
    tool_result_toggles:  Vec<(usize, usize)>,
}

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
            .map(|m| {
                serde_json::to_value(SessionMessage::from(m))
                    .expect("SessionMessage serialization cannot fail")
            })
            .collect()
    }

    /// Token estimate for the current conversation, recomputed only when the
    /// messages changed since the last frame (R14). Serializing the whole
    /// conversation every frame is wasteful; the version gate keeps it cheap.
    pub(crate) fn conversation_tokens(&mut self) -> u64 {
        if self.cached_token_estimate_version != self.messages_version {
            let msgs = self.conversation_messages();
            self.cached_token_estimate = lithe_rs::proxy::estimate_messages_tokens(&msgs);
            self.cached_token_estimate_version = self.messages_version;
        }
        self.cached_token_estimate
    }

    /// Estimate tokens for the pending turn: the cached conversation estimate
    /// plus the draft input (and any injected scratchpad context). Only the
    /// small draft/scratchpad delta is estimated per frame; the conversation
    /// base is the version-gated cache, so typing does not re-serialize the
    /// whole conversation every frame (R14 regression fix, H2).
    pub(crate) fn pending_turn_token_estimate(&mut self) -> u64 {
        let base = self.conversation_tokens();
        let mut extra = Vec::new();
        if !self.input.trim().is_empty() {
            extra.push(json!({"role": "user", "content": self.input}));
        }
        if let Some(system) = self.scratchpad_system_message() {
            extra.insert(0, system);
        }
        base + lithe_rs::proxy::estimate_messages_tokens(&extra)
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
        let ranges: Vec<(usize, usize)> = refs.iter().map(|r| (r.start, r.end)).collect();
        let mut hit_index = 0usize;
        for_each_segment(
            ui,
            text,
            &ranges,
            |ui, plain| {
                ui.label(plain);
            },
            |ui, hit| {
                if ui.link(hit).on_hover_text("Open in editor").clicked() {
                    *open_requested = Some(refs[hit_index].clone());
                }
                hit_index += 1;
            },
        );
    }

    /// Persist current session and load another one (lazily: only the selected
    /// session's messages are loaded).
    pub(crate) fn switch_session(&mut self, id: &str) {
        if self.current_session_id.as_deref() == Some(id) {
            return;
        }
        self.persist_session_settings();
        self.save_history();
        self.messages = self.store.load(id).into_iter().map(Message::from).collect();
        self.mark_messages_changed();
        self.visible = self.messages.len().min(self.visible_messages);
        self.current_session_id = Some(id.to_string());
        self.store.touch(id);
        self.scratchpad = self.store.load_scratchpad(id);
        self.scratchpad_dirty = false;
        self.clear_search();
        if let Some(settings) = self.store.load_settings(id) {
            self.apply_session_settings(settings);
        }
    }

    /// Recompute which messages match the search query.
    pub(crate) fn recompute_search(&mut self) {
        if self.search.query.trim().is_empty() {
            self.search.results.clear();
            self.search.current_match = None;
            return;
        }
        let contents: Vec<String> = self.messages.iter().map(|m| m.content.clone()).collect();
        self.search.results = lithe_rs::proxy::search::find_matching_indices(
            &contents,
            &self.search.query,
            self.search.regex,
        )
        .into_iter()
        .collect();
        if self.search.results.is_empty() {
            self.search.current_match = None;
        } else {
            let idx = self
                .search
                .current_match
                .unwrap_or(0)
                .min(self.search.results.len() - 1);
            self.search.current_match = Some(idx);
            self.reveal_message(self.search.results[idx]);
        }
    }

    /// Clear all search state.
    pub(crate) fn clear_search(&mut self) {
        self.search.results.clear();
        self.search.current_match = None;
        self.search.need_scroll_to = None;
    }

    /// Ensure `index` is inside the visible message window, then scroll to it.
    pub(crate) fn reveal_message(&mut self, index: usize) {
        let needed = self.messages.len().min(self.visible_messages);
        if index >= needed {
            self.visible = index + 1;
        }
        self.search.need_scroll_to = Some(index);
    }

    /// Move the current match by `delta` (+1/-1), wrapping around.
    pub(crate) fn step_search(&mut self, delta: isize) {
        if self.search.results.is_empty() {
            return;
        }
        let len = self.search.results.len() as isize;
        let cur = self.search.current_match.unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(len) as usize;
        self.search.current_match = Some(next);
        self.reveal_message(self.search.results[next]);
    }

    /// Recompute global (cross-session) search results on demand.
    pub(crate) fn recompute_global_search(&mut self) {
        if self.search.global_query.trim().is_empty() {
            self.search.global_hits.clear();
            return;
        }
        let metas = self.store.list();
        let mut sessions: Vec<lithe_rs::proxy::search::SessionSearchInput> = Vec::new();
        for meta in metas {
            let messages: Vec<String> = self
                .store
                .load(&meta.id)
                .into_iter()
                .map(|m| m.content)
                .collect();
            sessions.push(lithe_rs::proxy::search::SessionSearchInput {
                id: meta.id,
                title: meta.title,
                messages,
            });
        }
        self.search.global_hits = lithe_rs::proxy::search::find_global_hits(
            &sessions,
            &self.search.global_query,
            self.search.global_regex,
            MAX_GLOBAL_SEARCH_HITS,
        );
    }

    /// Open the session and scroll to the message of a global hit.
    pub(crate) fn jump_to_global_hit(&mut self, hit: &lithe_rs::proxy::search::GlobalHit) {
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
                egui::TextEdit::singleline(&mut self.search.query)
                    .hint_text("find in this conversation")
                    .desired_width(SEARCH_BAR_WIDTH),
            );
            if resp.changed() {
                self.recompute_search();
            }
            if ui.checkbox(&mut self.search.regex, "Regex").changed() {
                self.recompute_search();
            }
            if !self.search.results.is_empty() {
                let cur = self.search.current_match.unwrap_or(0);
                let mut buf = lithe_rs::utils::buf::StackBuf::<32>::new();
                write!(buf, "{}/{}", cur + 1, self.search.results.len()).unwrap();
                ui.label(buf.as_str());
                if ui.small_button("↑").clicked() {
                    self.step_search(-1);
                }
                if ui.small_button("↓").clicked() {
                    self.step_search(1);
                }
            } else if !self.search.query.trim().is_empty() {
                ui.weak("no matches");
            }
            if !self.search.query.trim().is_empty() && ui.small_button("✕").clicked() {
                self.search.query.clear();
                self.clear_search();
            }
        });
    }

    pub(crate) fn message_list(&mut self, ui: &mut egui::Ui) {
        // Message list: orchestration only; per-message rendering lives in
        // `render_message_card` (H1). Deferred actions are collected while
        // rendering (the loop borrows `self.messages`) and applied here.
        let mut actions = MessageActions::default();
        let scroll_target = self.search.need_scroll_to.take();
        let search_active = !self.search.query.trim().is_empty() && !self.search.results.is_empty();
        let scroll_out = egui::ScrollArea::both()
            .auto_shrink([false, true])
            .max_height(ui.available_height() - MESSAGE_LIST_BOTTOM_RESERVE)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                self.paging_header(ui);
                // R20: in agent mode, show the active skills as a `[Skills]`
                // banner at the top of the conversation so a skill toggle has a
                // visible effect (the same text is prepended to agent
                // requests).
                if self.mode == Mode::Agent {
                    let active = {
                        let agent_state = self.agent_state.lock().unwrap();
                        agent_state.active_skills().to_vec()
                    };
                    if !active.is_empty() {
                        ui.add_space(4.0);
                        ui.group(|ui| {
                            ui.label(format!(
                                "[Skills] {} — active skills for agent runs",
                                active.join(", ")
                            ));
                        });
                    }
                }
                if let Some((preview, _turns)) = self.summarize_preview {
                    ui.add_space(4.0);
                    ui.group(|ui| {
                        let mut buf = lithe_rs::utils::buf::StackBuf::<96>::new();
                        write!(
                            buf,
                            "Preview: Head: {} msgs | Summarized: {} msgs | Retained: {} msgs",
                            preview.head, preview.history, preview.tail
                        )
                        .unwrap();
                        ui.label(buf.as_str());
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
                    lithe_rs::proxy::paging::visible_start(self.visible, self.messages.len());
                for (i, msg) in self.messages[start..].iter().enumerate() {
                    let index = start + i;
                    let is_match = search_active && self.search.results.contains(&index);
                    let is_current = self
                        .search
                        .current_match
                        .map(|c| self.search.results.get(c) == Some(&index))
                        .unwrap_or(false);
                    let group_resp = ui.push_id(index, |ui| {
                        self.render_message_card(ui, index, msg, is_match, is_current, &mut actions)
                    });
                    if scroll_target == Some(index) {
                        ui.scroll_to_rect(
                            group_resp.inner.response.rect,
                            Some(egui::Align::Center),
                        );
                    }
                    ui.add_space(4.0);
                }
                for (index, now_open) in std::mem::take(&mut actions.thinking_toggles) {
                    if now_open {
                        self.expanded_thinking.insert(index);
                    } else {
                        self.expanded_thinking.remove(&index);
                    }
                }
                for (index, call_idx) in std::mem::take(&mut actions.tool_result_toggles) {
                    if !self.expanded_tool_results.remove(&(index, call_idx)) {
                        self.expanded_tool_results.insert((index, call_idx));
                    }
                }
                if self.loading
                    && self.active_run_session.as_deref() == self.current_session_id.as_deref()
                {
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

        if actions.retry_requested {
            self.retry();
        }
        if let Some(call_id) = actions.tool_retry_requested {
            self.retry_tool_step(&call_id);
        }
        if let Some(r) = actions.open_requested {
            self.open_file_at(&r);
        }
    }

    /// Paging header row: hide/show older messages and the Summarize entry.
    fn paging_header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if self.visible > self.visible_messages && ui.button("Hide older").clicked() {
                self.visible = lithe_rs::proxy::paging::page_collapse(
                    self.visible,
                    self.visible_messages,
                    self.messages.len(),
                );
            }
            if self.messages.len() > self.visible {
                let mut buf = lithe_rs::utils::buf::StackBuf::<64>::new();
                write!(
                    buf,
                    "See older… ({} more)",
                    self.messages.len() - self.visible
                )
                .unwrap();
                if ui.button(buf.as_str()).clicked() {
                    self.visible = lithe_rs::proxy::paging::page_more(
                        self.visible,
                        self.show_more_increment,
                        self.messages.len(),
                    );
                }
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
                let preview =
                    lithe_rs::proxy::compaction::buffer_preview(&msgs, window_size, budget);
                self.summarize_preview = Some((preview, window_size));
            }
        });
    }

    /// Render one message card: role header, reasoning block, tool calls, and
    /// content (search-highlighted or markdown). Mutations are deferred
    /// through `actions` so callers can apply them after the render loop ends
    /// without holding borrows across it.
    fn render_message_card(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        msg: &Message,
        is_match: bool,
        is_current: bool,
        actions: &mut MessageActions,
    ) -> egui::InnerResponse<()> {
        // Subtle separator between turns instead of a bordered group per
        // message, so the conversation reads as one scrolling surface with
        // less card chrome (74.1.2).
        if index > 0 {
            ui.separator();
        }
        ui.scope(|ui| {
            // Fill the pane so wrapped text tracks the real available width
            // (side panels open/closed and resized) instead of the scope
            // collapsing to its content width and wrapping early.
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.weak(&msg.role);
                // Copy appears only while this message's header row is hovered
                // (reduced per-message chrome); Retry stays available on the
                // latest completed assistant turn. The band spans the full row
                // width (the cursor has already advanced past the role label).
                let header_band = egui::Rect::from_min_max(
                    egui::pos2(ui.min_rect().min.x, ui.cursor().min.y),
                    egui::pos2(
                        ui.min_rect().max.x,
                        ui.cursor().min.y + ui.text_style_height(&egui::TextStyle::Body) * 1.8,
                    ),
                );
                let pointer = ui.input(|i| i.pointer.hover_pos());
                if pointer.is_some_and(|p| header_band.contains(p))
                    && ui.small_button("Copy").clicked()
                {
                    ui.ctx().copy_text(msg.content.clone());
                }
                // Retry regenerates the most recent completed assistant reply
                // (re-runs its turn).
                if !self.loading
                    && msg.role == "assistant"
                    && index == self.messages.len() - 1
                    && ui.small_button("Retry").clicked()
                {
                    actions.retry_requested = true;
                }
            });
            if self.show_reasoning
                && let Some(reasoning) = &msg.reasoning
            {
                let is_streaming =
                    self.loading && index == self.messages.len() - 1 && msg.role == "assistant";
                if let Some(now_open) = render_reasoning_block(
                    ui,
                    is_streaming,
                    self.auto_fold_reasoning,
                    self.expanded_thinking.contains(&index),
                    reasoning,
                ) {
                    actions.thinking_toggles.push((index, now_open));
                }
            }
            if self.show_tool_calls && !msg.tool_calls.is_empty() {
                self.render_tool_calls(ui, index, msg, actions);
            }
            if is_match {
                let ranges = self.message_render_cache.borrow_mut().search_ranges(
                    &msg.content,
                    &self.search.query,
                    self.search.regex,
                );
                render_search_highlighted(ui, &msg.content, &ranges, is_current);
            } else {
                // Render content as markdown (parsed blocks memoized per
                // content, M3).
                let blocks = self
                    .message_render_cache
                    .borrow_mut()
                    .markdown_blocks(&msg.content);
                for block in blocks.iter() {
                    match block {
                        markdown::Block::Paragraph(spans) => {
                            // Wrap at the full available width so the
                            // paragraph tracks the real pane width
                            // (side panels open/closed and resized)
                            // instead of the layout collapsing toward
                            // content. `with_layout` only claims the
                            // height the text actually uses.
                            wrapped_pane_at(ui, PROSE_MAX_WIDTH.min(ui.available_width()), |ui| {
                                for span in spans {
                                    match span {
                                        markdown::Span::Text(t) => {
                                            self.render_text_with_references(
                                                ui,
                                                t,
                                                &mut actions.open_requested,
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
                            });
                        },
                        markdown::Block::CodeBlock { lang, code } => {
                            ui.add_space(4.0);
                            ui.group(|ui| {
                                ui.horizontal(|ui| {
                                    let label = if lang.is_empty() { "text" } else { lang };
                                    let mut buf = lithe_rs::utils::buf::StackBuf::<40>::new();
                                    write!(buf, "lang: {label}").unwrap();
                                    ui.weak(buf.as_str());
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
                            // Wrap at the pane width like a paragraph; a flat
                            // `ui.label` keeps its natural width and widens
                            // the scroll content.
                            wrapped_pane(ui, |ui| {
                                ui.label("•");
                                self.render_text_with_references(
                                    ui,
                                    item,
                                    &mut actions.open_requested,
                                );
                            });
                        },
                        markdown::Block::Heading { level, spans } => {
                            ui.add_space(4.0);
                            let size = match level {
                                1 => HEADING_SIZE_LEVEL_1,
                                2 => HEADING_SIZE_LEVEL_2,
                                _ => HEADING_SIZE_LEVEL_3_PLUS,
                            };
                            wrapped_pane(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    for span in spans {
                                        match span {
                                            markdown::Span::Text(t) => {
                                                ui.label(
                                                    egui::RichText::new(t).size(size).strong(),
                                                );
                                            },
                                            markdown::Span::InlineCode(c) => {
                                                ui.code(egui::RichText::new(c).size(size));
                                            },
                                            markdown::Span::Bold(b) => {
                                                ui.label(
                                                    egui::RichText::new(b).size(size).strong(),
                                                );
                                            },
                                        }
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        },
                    }
                }
            }
        })
    }

    /// Render the collapsible tool-call section of a message card.
    fn render_tool_calls(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        msg: &Message,
        actions: &mut MessageActions,
    ) {
        let mut buf = lithe_rs::utils::buf::StackBuf::<32>::new();
        write!(buf, "Tools ({})", msg.tool_calls.len()).unwrap();
        ui.collapsing(buf.as_str(), |ui| {
            for (call_idx, call) in msg.tool_calls.iter().enumerate() {
                let id = call["id"].as_str().unwrap_or("");
                let name = call["function"]["name"].as_str().unwrap_or("?");
                let arguments = call["function"]["arguments"].as_str().unwrap_or("");
                // Link-aware rendering: file/line paths in the call (and its
                // result) open the editor (69.2).
                self.render_text_with_references(
                    ui,
                    &format!("{name}({arguments})"),
                    &mut actions.open_requested,
                );
                if let Some(result) = call["result"].as_str() {
                    let is_error = result.trim_start().starts_with("Error");
                    let expanded = self.expanded_tool_results.contains(&(index, call_idx));
                    let truncated = result.chars().count() > TOOL_RESULT_SNIPPET_LEN;
                    let snippet_cow;
                    let shown = if expanded {
                        result
                    } else {
                        snippet_cow = truncate_chars(result, TOOL_RESULT_SNIPPET_LEN);
                        snippet_cow.as_ref()
                    };
                    ui.horizontal(|ui| {
                        self.render_text_with_references(
                            ui,
                            &format!("→ {shown}"),
                            &mut actions.open_requested,
                        );
                        if truncated {
                            let label = if expanded { "Show less" } else { "Show more" };
                            if ui.small_button(label).clicked() {
                                actions.tool_result_toggles.push((index, call_idx));
                            }
                        }
                        // Per-step retry (70.2): resume from just before this
                        // failed tool call.
                        if is_error
                            && !self.loading
                            && !id.is_empty()
                            && ui.small_button("Retry").clicked()
                        {
                            actions.tool_retry_requested = Some(id.to_string());
                        }
                    });
                }
            }
        });
    }

    pub(crate) fn agent_run_control(&mut self, ui: &mut egui::Ui) {
        // Agent run control: Continue after iteration cap, Try again after
        // error. Shown only when no run is active.
        if self.loading {
            if !self.queue.is_empty() {
                ui.horizontal(|ui| {
                    let mut buf = lithe_rs::utils::buf::StackBuf::<96>::new();
                    write!(
                        buf,
                        "⏳ Queued: {} message(s) waiting for current turn to finish",
                        self.queue.len()
                    )
                    .unwrap();
                    ui.label(buf.as_str());
                });
            }
        } else {
            match self.timeline.outcome {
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
                        if self.timeline.history.is_some()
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
            // Iterate in call-id order so rows do not reorder across frames
            // (HybridMap order is unspecified, M5).
            let mut calls: Vec<_> = self.pending_tool_calls.iter().collect();
            calls.sort_by(|a, b| a.0.cmp(b.0));
            for (_call_id, call) in calls {
                let badge = tool_badge(&call.name);
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(badge.color, badge.label);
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
        if !self.pending.list.is_empty() || !self.queue.is_empty() {
            let mut buf = lithe_rs::utils::buf::StackBuf::<32>::new();
            write!(
                buf,
                "Pending ({})",
                self.pending.list.len() + self.queue.len()
            )
            .unwrap();
            ui.collapsing(buf.as_str(), |ui| {
                let due = lithe_rs::proxy::scheduler::now_secs();
                let mut to_cancel: Option<String> = None;

                for send in &self.pending.list {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(lithe_rs::proxy::scheduler::format_utc(send.due_at_secs));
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
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Queued:");
                        ui.label(prompt.as_str());
                        if ui.small_button("Cancel").clicked() {
                            queue_to_cancel = Some(i);
                        }
                    });
                }
                if let Some(index) = queue_to_cancel {
                    self.queue.remove(index);
                }
            });
        }
    }
}

/// Render `content` split at the given byte ranges: plain text before/between/
/// after ranges goes through `plain`, each range through `hit`. Both segment
/// walks in this file (reference links, search highlights) share this shape
/// (L2).
fn for_each_segment(
    ui: &mut egui::Ui,
    content: &str,
    ranges: &[(usize, usize)],
    mut plain: impl FnMut(&mut egui::Ui, &str),
    mut hit: impl FnMut(&mut egui::Ui, &str),
) {
    let mut cursor = 0usize;
    for &(s, e) in ranges {
        if s > cursor {
            plain(ui, &content[cursor..s]);
        }
        if e > s {
            hit(ui, &content[s..e]);
        }
        cursor = e;
    }
    if cursor < content.len() {
        plain(ui, &content[cursor..]);
    }
}

/// Run `f` inside a left-to-right wrap layout, so paragraphs and list items
/// track the real pane width instead of collapsing to content width (L3).
fn wrapped_pane(ui: &mut egui::Ui, f: impl FnOnce(&mut egui::Ui)) {
    wrapped_pane_at(ui, f32::INFINITY, f);
}

/// Same as [`wrapped_pane`] but capped at `max_width`, used for prose so wide
/// windows keep a readable measure (74.2.2).
fn wrapped_pane_at(ui: &mut egui::Ui, max_width: f32, f: impl FnOnce(&mut egui::Ui)) {
    ui.scope(|ui| {
        ui.set_min_width(ui.available_width());
        ui.set_max_width(max_width);
        ui.with_layout(
            egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
            f,
        );
    });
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
        for_each_segment(
            ui,
            content,
            ranges,
            |ui, plain| {
                ui.label(plain);
            },
            |ui, hit| {
                ui.label(egui::RichText::new(hit).background_color(bg));
            },
        );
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

    let mut header_buf = lithe_rs::utils::buf::StackBuf::<256>::new();
    let header = if is_streaming {
        "Thinking…"
    } else {
        write!(header_buf, "Thinking · {}", reasoning_summary(reasoning)).unwrap();
        header_buf.as_str()
    };
    let header_resp = state.show_header(ui, |ui| {
        ui.strong(header);
    });
    let (toggle_resp, _, _body) = header_resp.body(|ui| {
        ui.label(reasoning);
    });
    toggle_resp.clicked().then_some(!open)
}
