use crate::*;

impl LitheApp {
    pub(crate) fn input_area(&mut self, ui: &mut egui::Ui) {
        // Input area.
        ui.separator();
        let input_id = ui.scope_id().with("chat_input");
        let input_focused = ui.memory(|m| m.focused() == Some(input_id));

        // Intercept Alt+Enter (steer) and plain Enter (submit) before the
        // MultiEdit sees them. Shift+Enter passes through to the editor,
        // which inserts a newline.
        let mut submit_after = false;
        let mut steer_after = false;
        if input_focused
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
            && ui.input(|i| i.modifiers.alt)
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::Enter))
        {
            steer_after = true;
        }
        if input_focused
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
            && !ui.input(|i| i.modifiers.shift)
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        {
            submit_after = true;
        }

        // Agent-mode context buttons (70.1): inject explicit path/selection
        // context into the draft prompt. Shown only in agent mode.
        if self.mode == Mode::Agent {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        self.file_context_snippet().is_some(),
                        egui::Button::new("+ File"),
                    )
                    .on_hover_text("Append the open file's path to the prompt")
                    .clicked()
                    && let Some(s) = self.file_context_snippet()
                {
                    self.append_context(s);
                }
                if ui
                    .button("+ Directory")
                    .on_hover_text("Append the directory of the open file (or the workspace root)")
                    .clicked()
                {
                    self.append_context(self.directory_context_snippet());
                }
                if ui
                    .add_enabled(
                        self.selection_context_snippet().is_some(),
                        egui::Button::new("+ Selection"),
                    )
                    .on_hover_text("Append the current editor selection")
                    .clicked()
                    && let Some(s) = self.selection_context_snippet()
                {
                    self.append_context(s);
                }
            });
        }

        // The editor spans its own row so the action buttons below are never
        // pushed past the window's right edge at narrow widths. It auto-grows
        // with the draft up to a row cap; beyond that the outer scroll area
        // takes over and sticks to the bottom, so the newest lines and the
        // caret stay visible (a bare multiline `TextEdit` clips overflow
        // without scrolling).
        let input_rows = draft_visual_rows(&self.input);
        let row_height = ui.text_style_height(&egui::TextStyle::Body);
        let max_input_height = CHAT_INPUT_MAX_ROWS as f32 * row_height + 6.0;
        egui::ScrollArea::vertical()
            .id_salt("chat_input_scroll")
            .max_height(max_input_height)
            .auto_shrink([false, true])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.input)
                        .id(input_id)
                        .hint_text(
                            egui::RichText::new(chat_input_hint(self.queue.len()))
                                .color(egui::Color32::from_gray(150)),
                        )
                        .desired_rows(input_rows)
                        .desired_width(f32::INFINITY),
                );
            });
        if submit_after {
            self.submit();
        }
        if steer_after {
            self.steer();
        }
        ui.horizontal(|ui| {
            if ui.button("Send").clicked() {
                self.submit();
            }
            if !self.input.trim().is_empty() {
                let est = self.pending_turn_token_estimate();
                ui.weak(format!("≈ {est} tokens"));
            }
            if ui.button("Send later…").clicked() {
                self.pending.show_schedule_form = !self.pending.show_schedule_form;
            }
        });
    }

    pub(crate) fn send_later_form(&mut self, ui: &mut egui::Ui) {
        // Send-later schedule form.
        if self.pending.show_schedule_form {
            // Wrap so a narrow central pane folds the Schedule button onto the
            // next line instead of clipping it off-screen (same bug as the
            // status footer).
            ui.horizontal_wrapped(|ui| {
                ui.label("Delay:");
                ui.add(
                    egui::DragValue::new(&mut self.pending.send_later_delay)
                        .range(1..=lithe_rs::proxy::delay::MAX_DELAY_VALUE),
                );
                egui::ComboBox::from_id_salt("send_later_unit")
                    .selected_text(lithe_rs::proxy::delay::delay_unit_label(
                        self.pending.send_later_unit,
                    ))
                    .show_ui(ui, |ui| {
                        for unit in [
                            lithe_rs::proxy::delay::DelayUnit::Seconds,
                            lithe_rs::proxy::delay::DelayUnit::Minutes,
                            lithe_rs::proxy::delay::DelayUnit::Hours,
                            lithe_rs::proxy::delay::DelayUnit::Days,
                        ] {
                            ui.selectable_value(
                                &mut self.pending.send_later_unit,
                                unit,
                                lithe_rs::proxy::delay::delay_unit_label(unit),
                            );
                        }
                    });
                ui.label("or absolute UTC:");
                let invalid = !self.pending.send_later_datetime.is_empty()
                    && lithe_rs::proxy::scheduler::parse_utc_datetime(
                        &self.pending.send_later_datetime,
                    )
                    .is_none();
                let mut field = egui::TextEdit::singleline(&mut self.pending.send_later_datetime)
                    .hint_text(DATETIME_FORMAT_HINT);
                if invalid {
                    field = field.text_color(egui::Color32::RED);
                }
                if ui.add(field).changed() {
                    self.pending.send_later_datetime =
                        autofill_datetime_separators(&self.pending.send_later_datetime);
                }
                if ui.button("Schedule").clicked() {
                    let status = self.schedule_send_later();
                    ui.horizontal(|ui| {
                        ui.label(status);
                    });
                }
            });
        }
    }

    pub(crate) fn status_footer(&mut self, ui: &mut egui::Ui) {
        // Status footer: live proxy snapshot (model, tokens, headroom).
        ui.separator();
        let snapshot = self
            .state
            .0
            .router()
            .status_snapshot(std::time::Instant::now());
        ui.horizontal_wrapped(|ui| {
            self.render_served_summary(ui, &snapshot);
            ui.separator();
            self.render_context_usage(ui);
            ui.separator();
            self.render_last_served(ui);
            ui.separator();
            self.render_limiter_headroom(ui, &snapshot);
            self.render_reload_and_summarize_status(ui);
        });
        // Detailed limiter windows live behind a disclosure so the always-
        // visible footer stays compact (74.4.1).
        self.render_limiter_details(ui, &snapshot);
    }

    /// Model + aggregate served-request/token counts across deployments.
    fn render_served_summary(
        &self,
        ui: &mut egui::Ui,
        snapshot: &lithe_rs::proxy::status::ProxyStatus,
    ) {
        let total_requests: u64 = snapshot.deployments.iter().map(|d| d.requests_served).sum();
        let total_tokens: u64 = snapshot.deployments.iter().map(|d| d.tokens_served).sum();
        ui.label(format!("Model: {}", self.model));
        ui.separator();
        ui.label(format!("Requests: {total_requests}"));
        ui.separator();
        ui.label(format!("Tokens: {total_tokens}"));
        ui.separator();
        ui.label(format!("Deployments: {}", snapshot.deployments.len()));
    }

    /// Context-window usage indicator (token estimate cached across frames).
    fn render_context_usage(&mut self, ui: &mut egui::Ui) {
        let tokens = self.conversation_tokens();
        let model_id = self.effective_model();
        let window = if model_id == "any" {
            self.state.0.router().min_response_context_any()
        } else {
            self.state.0.router().context_window_for_model(&model_id)
        };
        if let Some(max_tokens) = window {
            let frac = (tokens as f32) / (max_tokens as f32);
            let color = if frac > CONTEXT_USAGE_WARN_FRAC {
                egui::Color32::LIGHT_RED
            } else {
                egui::Color32::LIGHT_GREEN
            };
            ui.add(
                egui::ProgressBar::new(frac.min(1.0))
                    .desired_width(CONTEXT_USAGE_BAR_WIDTH)
                    .fill(color)
                    .text(format!("{}/{} ({:.0}%)", tokens, max_tokens, frac * 100.0)),
            );
        } else {
            ui.label(format!("Tokens: {}", tokens));
        }
    }

    /// Which deployment served the most recent completed turn.
    fn render_last_served(&self, ui: &mut egui::Ui) {
        match self.last_served.as_deref() {
            Some(key) => {
                ui.label(format!("last turn served by: {key}"));
            },
            None => {
                ui.label("last turn: not routed yet");
            },
        }
    }

    /// Headroom: first window of the most-recently-updated limited deployment.
    fn render_limiter_headroom(
        &self,
        ui: &mut egui::Ui,
        snapshot: &lithe_rs::proxy::status::ProxyStatus,
    ) {
        let mut limited = snapshot
            .deployments
            .iter()
            .filter(|d| !d.unlimited)
            .collect::<Vec<_>>();
        limited.sort_by_key(|d| std::cmp::Reverse(d.requests_served));
        if let Some(d) = limited.first() {
            ui.label(format!("Limiter: {} (limited)", d.model));
        } else {
            ui.label("Limiter: unlimited");
        }
    }

    /// Per-deployment limiter windows behind a collapsible disclosure, kept
    /// out of the always-visible footer (74.4.1).
    fn render_limiter_details(
        &self,
        ui: &mut egui::Ui,
        snapshot: &lithe_rs::proxy::status::ProxyStatus,
    ) {
        let mut limited = snapshot
            .deployments
            .iter()
            .filter(|d| !d.unlimited)
            .collect::<Vec<_>>();
        limited.sort_by_key(|d| std::cmp::Reverse(d.requests_served));
        if limited.is_empty() {
            return;
        }
        ui.collapsing(format!("Limiter details ({})", limited.len()), |ui| {
            for d in limited {
                let windows = d
                    .windows
                    .iter()
                    .map(|w| format!("{} {}/{}", w.kind, w.used, w.max))
                    .collect::<Vec<_>>()
                    .join(", ");
                ui.label(format!("{}: {}", d.model, windows));
            }
        });
    }

    /// Reload and summarize status lines, when non-empty.
    fn render_reload_and_summarize_status(&self, ui: &mut egui::Ui) {
        if !self.reload_status.is_empty() {
            ui.separator();
            ui.weak(&self.reload_status);
        }
        if !self.summarize_status.is_empty() {
            ui.separator();
            if self.summarize_status.starts_with("summarize failed") {
                ui.colored_label(egui::Color32::LIGHT_RED, &self.summarize_status);
            } else {
                ui.weak(&self.summarize_status);
            }
        }
    }
}
