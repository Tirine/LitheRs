use crate::*;

/// Visual gap between toolbar groups: extra space around a separator so
/// related controls read as groups instead of an undifferentiated stream
/// (74.3).
fn toolbar_group_gap(ui: &mut egui::Ui) {
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(4.0);
}

/// Display label for an effort level ("none" → "None", "xhigh" → "Xhigh").
fn effort_label(level: &str) -> String {
    let mut chars = level.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

impl LitheApp {
    pub(crate) fn toolbar(&mut self, ui: &mut egui::Ui) {
        // Top toolbar. Items wrap onto additional rows when the window is too
        // narrow to fit them on one line, so every control (including Stop)
        // stays reachable without widening the window. Panel-visibility
        // selectors come first so they wrap last.
        ui.horizontal_wrapped(|ui| {
            // Panel-visibility toggles read as a group; they use the
            // selectable-toggle style so the active panels have a clear
            // selected state (74.5.4).
            ui.toggle_value(&mut self.panel_visibility.sessions, "Sessions");
            ui.toggle_value(&mut self.panel_visibility.workspace, "Workspace");
            ui.toggle_value(&mut self.panel_visibility.skills, "Skills");
            ui.toggle_value(&mut self.panel_visibility.automations, "Automations");
            ui.toggle_value(&mut self.panel_visibility.scratchpad, "Scratchpad");
            ui.toggle_value(&mut self.panel_visibility.board, "Board");
            toolbar_group_gap(ui);
            ui.heading("Lithe UI");
            toolbar_group_gap(ui);
            ui.label("Model:");
            let model_before = self.model.clone();
            egui::ComboBox::from_id_salt("model_picker")
                .selected_text(&self.model)
                .show_ui(ui, |ui| {
                    for m in &self.models {
                        ui.selectable_value(&mut self.model, m.clone(), m);
                    }
                });
            if self.model != model_before {
                self.persist_session_settings();
            }
            ui.label("Mode:");
            let mode_before = self.mode;
            egui::ComboBox::from_id_salt("mode_picker")
                .selected_text(match self.mode {
                    Mode::Chat => "Chat",
                    Mode::Agent => "Agent",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.mode, Mode::Chat, "Chat");
                    ui.selectable_value(&mut self.mode, Mode::Agent, "Agent");
                });
            if self.mode != mode_before {
                self.persist_ui_state();
                self.persist_session_settings();
            }
            if self.mode == Mode::Agent {
                ui.label("Agent:");
                let selected_name = self.selected_agent_name();
                let agent_before = self.selected_agent.clone();
                egui::ComboBox::from_id_salt("agent_picker")
                    .selected_text(selected_name)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(self.selected_agent.is_none(), "Default")
                            .clicked()
                        {
                            self.selected_agent = None;
                        }
                        for agent in &self.agents {
                            let selected =
                                self.selected_agent.as_deref() == Some(agent.id.as_str());
                            if ui.selectable_label(selected, &agent.name).clicked() {
                                self.selected_agent = Some(agent.id.clone());
                            }
                        }
                    });
                if self.selected_agent != agent_before {
                    self.persist_session_settings();
                }
                if ui.button("Manage…").clicked() {
                    self.agent_config_open = !self.agent_config_open;
                }
            }
            toolbar_group_gap(ui);
            if ui
                .checkbox(&mut self.show_tool_calls, "Tool calls")
                .on_hover_text("Show tool calls from agent steps and chat-mode streams")
                .changed()
            {
                self.persist_ui_state();
            }
            if ui
                .checkbox(&mut self.show_reasoning, "Reasoning")
                .on_hover_text("Show reasoning/thinking blocks in the conversation")
                .changed()
            {
                self.persist_ui_state();
            }
            // Per-run reasoning-effort selector, shown only when the active
            // deployment supports reasoning effort (mix mode checks all pools).
            let model_arg = if self.model == DEFAULT_MODEL {
                None
            } else {
                Some(self.model.as_str())
            };
            let router = self.state.0.router();
            if router.model_supports_reasoning(model_arg) {
                let efforts = router.model_reasoning_efforts(model_arg);
                // A persisted selection the active model does not offer is
                // stale; drop it back to off instead of sending an effort the
                // model rejects.
                if self
                    .reasoning_effort
                    .as_deref()
                    .is_some_and(|e| !efforts.contains(&e))
                {
                    self.reasoning_effort = None;
                    self.persist_ui_state();
                }
                ui.label("Effort");
                let selected = self.reasoning_effort.as_deref().unwrap_or("Off");
                let mut effort = selected.to_string();
                egui::ComboBox::from_id_salt("effort_picker")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut effort, "off".to_string(), "Off");
                        for level in efforts {
                            ui.selectable_value(
                                &mut effort,
                                level.to_string(),
                                effort_label(level),
                            );
                        }
                    });
                let new_effort = (effort != "off").then_some(effort);
                if new_effort != self.reasoning_effort {
                    self.reasoning_effort = new_effort;
                    self.persist_ui_state();
                    self.persist_session_settings();
                }
            }
            if self.loading {
                toolbar_group_gap(ui);
                if ui.button("Stop").clicked() {
                    self.stop();
                }
            }
            toolbar_group_gap(ui);
            ui.toggle_value(&mut self.timeline.show, "Agent events");
        });
        ui.separator();
    }
}
