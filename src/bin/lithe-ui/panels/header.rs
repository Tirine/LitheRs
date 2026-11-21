use crate::*;

impl LitheApp {
    pub(crate) fn toolbar(&mut self, ui: &mut egui::Ui) {
        // Top toolbar. Items wrap onto additional rows when the window is too
        // narrow to fit them on one line, so every control (including Stop)
        // stays reachable without widening the window. Panel-visibility
        // selectors come first so they wrap last.
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.panel_visibility.sessions, "Sessions");
            ui.checkbox(&mut self.panel_visibility.workspace, "Workspace");
            ui.checkbox(&mut self.panel_visibility.skills, "Skills");
            ui.checkbox(&mut self.panel_visibility.automations, "Automations");
            ui.checkbox(&mut self.panel_visibility.scratchpad, "Scratchpad");
            ui.separator();
            ui.heading("Lithe UI");
            ui.separator();
            ui.label("Model:");
            egui::ComboBox::from_id_salt("model_picker")
                .selected_text(&self.model)
                .show_ui(ui, |ui| {
                    for m in &self.models {
                        ui.selectable_value(&mut self.model, m.clone(), m);
                    }
                });
            ui.separator();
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
            }
            ui.separator();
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
            if self.state.0.router().model_supports_reasoning(model_arg) {
                ui.separator();
                ui.label("Effort");
                let mut effort = self
                    .reasoning_effort
                    .clone()
                    .unwrap_or_else(|| "off".to_string());
                let selected = match self.reasoning_effort.as_deref() {
                    None => "Off",
                    Some(e) => e,
                };
                egui::ComboBox::from_id_salt("effort_picker")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut effort, "off".to_string(), "Off");
                        ui.selectable_value(&mut effort, "minimal".to_string(), "Minimal");
                        ui.selectable_value(&mut effort, "low".to_string(), "Low");
                        ui.selectable_value(&mut effort, "medium".to_string(), "Medium");
                        ui.selectable_value(&mut effort, "high".to_string(), "High");
                        ui.selectable_value(&mut effort, "xhigh".to_string(), "Xhigh");
                    });
                let new_effort = (effort != "off").then_some(effort);
                if new_effort != self.reasoning_effort {
                    self.reasoning_effort = new_effort;
                    self.persist_ui_state();
                }
            }
            if self.loading {
                ui.separator();
                if ui.button("Stop").clicked() {
                    self.stop();
                }
            }
            ui.separator();
            ui.checkbox(&mut self.show_agent_events, "Agent events");
        });
        ui.separator();
    }
}
