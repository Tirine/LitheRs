use crate::*;

impl LitheApp {
    pub(crate) fn skills_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Skills");
        ui.separator();
        // The whole body scrolls as one unit so the skill toggles and the
        // overrides/agent-context sections stay reachable on short panels.
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(ui.available_height())
            .show(ui, |ui| {
                if ui.button("Configure Session Tools...").clicked() {
                    self.session_tools_open = true;
                }
                ui.separator();
                let mut skills_changed = false;
                {
                    let mut agent_state = self.agent_state.lock().unwrap();
                    for skill in &self.skills {
                        let mut active = agent_state
                            .active_skills()
                            .contains(&skill.name().to_string());
                        if ui.checkbox(&mut active, skill.name()).changed() {
                            skills_changed = true;
                            if active {
                                agent_state.activate_skill(skill.name());
                            } else {
                                agent_state.deactivate_skill(skill.name());
                            }
                        }
                    }
                }
                if skills_changed {
                    // Keep each session's skill selection in its own snapshot.
                    self.persist_session_settings();
                }
                ui.separator();
                ui.collapsing("Skill overrides", |ui| {
                    for (name, draft) in &mut self.skill_override_drafts {
                        ui.push_id(name, |ui| {
                            ui.strong(name);
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Model:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut draft.model)
                                        .hint_text("default")
                                        .desired_width(SKILL_OVERRIDE_MODEL_WIDTH),
                                );
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Temp:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut draft.temperature)
                                        .hint_text("unset")
                                        .desired_width(SKILL_OVERRIDE_TEMP_WIDTH),
                                );
                                ui.label("Max tokens:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut draft.max_tokens)
                                        .hint_text("unset")
                                        .desired_width(SKILL_OVERRIDE_MAX_TOKENS_WIDTH),
                                );
                            });
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Apply skill overrides").clicked() {
                            self.skill_override_status = self.save_skill_overrides();
                        }
                        if !self.skill_override_status.is_empty() {
                            ui.label(&self.skill_override_status);
                        }
                    });
                });
                ui.separator();
                ui.collapsing("Agent context", |ui| {
                    // Read-only diagnostics: lower contrast so the panel's
                    // primary controls (skill toggles, overrides) keep the
                    // visual weight (74.1.1).
                    ui.weak(format!("Model: {}", self.model));
                    ui.weak(format!("Max iterations: {}", self.max_agent_iterations));
                    {
                        let agent_state = self.agent_state.lock().unwrap();
                        ui.weak(format!("Workspace: {:?}", agent_state.workspace_root));
                        let tool_names = self.effective_tool_names();
                        ui.weak(format!(
                            "Tools ({}): {}",
                            tool_names.len(),
                            tool_names.join(", ")
                        ));
                        let active = agent_state.active_skills();
                        ui.weak(format!(
                            "Active skills ({}): {}",
                            active.len(),
                            if active.is_empty() {
                                "none".to_string()
                            } else {
                                active.join(", ")
                            }
                        ));
                    }
                    self.tool_test_section(ui);
                });
            });
    }
}
