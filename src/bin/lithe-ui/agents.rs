use crate::*;

impl LitheApp {
    /// Display name of the agent used for agent-mode runs.
    pub(crate) fn selected_agent_name(&self) -> String {
        let Some(id) = &self.selected_agent else {
            return "Default".to_string();
        };
        self.agents
            .iter()
            .find(|a| &a.id == id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "Default".to_string())
    }

    /// The selected agent definition, if any.
    pub(crate) fn selected_agent_def(&self) -> Option<&AgentDefinition> {
        let id = self.selected_agent.as_ref()?;
        self.agents.iter().find(|a| &a.id == id)
    }

    /// Agent-config editor window (Phase 79). Renders as a floating window so
    /// it stays usable while the user inspects other panels.
    pub(crate) fn agent_config_window(&mut self, ctx: &egui::Context) {
        let mut open = self.agent_config_open;
        let mut close = false;
        egui::Window::new("Agents")
            .open(&mut open)
            .default_width(440.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("New").clicked() {
                        self.agent_draft = AgentDraft::new();
                    }
                    let can_delete = self.agent_draft.editing_id.is_some();
                    if ui
                        .add_enabled(can_delete, egui::Button::new("Delete"))
                        .clicked()
                    {
                        self.delete_selected_agent();
                    }
                });
                ui.separator();

                // Picker: load an existing agent into the draft.
                if !self.agents.is_empty() {
                    ui.label("Edit agent:");
                    for agent in &self.agents {
                        let selected =
                            self.agent_draft.editing_id.as_deref() == Some(agent.id.as_str());
                        if ui.selectable_label(selected, &agent.name).clicked() {
                            self.agent_draft = AgentDraft::from_definition(agent);
                        }
                    }
                    ui.separator();
                }

                ui.label("Name");
                ui.text_edit_singleline(&mut self.agent_draft.name);
                ui.label("Model (empty = current selection)");
                egui::ComboBox::from_id_salt("agent_draft_model")
                    .selected_text(if self.agent_draft.model.is_empty() {
                        "Current selection".to_string()
                    } else {
                        self.agent_draft.model.clone()
                    })
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                self.agent_draft.model.is_empty(),
                                "Current selection",
                            )
                            .clicked()
                        {
                            self.agent_draft.model.clear();
                        }
                        for m in &self.models {
                            if ui
                                .selectable_label(self.agent_draft.model == *m, m)
                                .clicked()
                            {
                                self.agent_draft.model = m.clone();
                            }
                        }
                    });

                ui.add_space(4.0);
                ui.label("Skills");
                let skill_names: Vec<String> =
                    self.skills.iter().map(|s| s.name().to_string()).collect();
                if skill_names.is_empty() {
                    ui.weak("(no skills loaded)");
                } else {
                    for name in &skill_names {
                        let mut on = self.agent_draft.skills.contains(name);
                        if ui.checkbox(&mut on, name).changed() {
                            if on {
                                self.agent_draft.skills.insert(name.clone());
                            } else {
                                self.agent_draft.skills.remove(name);
                            }
                        }
                    }
                }

                ui.add_space(4.0);
                ui.checkbox(&mut self.agent_draft.use_all_tools, "Use all tools");
                if !self.agent_draft.use_all_tools {
                    let tool_names = self.tool_names();
                    if tool_names.is_empty() {
                        ui.weak("(no tools registered)");
                    } else {
                        for name in &tool_names {
                            let mut on = self.agent_draft.tools.contains(name);
                            if ui.checkbox(&mut on, name).changed() {
                                if on {
                                    self.agent_draft.tools.insert(name.clone());
                                } else {
                                    self.agent_draft.tools.remove(name);
                                }
                            }
                        }
                    }
                }

                ui.add_space(4.0);
                ui.label("System prompt");
                ui.add(
                    egui::TextEdit::multiline(&mut self.agent_draft.system_prompt)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                );

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let valid = !self.agent_draft.name.trim().is_empty();
                    if ui.add_enabled(valid, egui::Button::new("Save")).clicked() {
                        self.save_agent_draft();
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            });
        if close {
            open = false;
        }
        self.agent_config_open = open;
    }

    /// Names of every tool registered in the agent state, sorted for display.
    pub(crate) fn tool_names(&self) -> Vec<String> {
        let mut names = self.agent_state.lock().unwrap().tool_names();
        names.sort();
        names
    }

    /// Persist the draft as an `AgentDefinition`, replacing or appending to
    /// `self.agents`. New agents get an id regenerated until it is unique
    /// across the saved list.
    pub(crate) fn save_agent_draft(&mut self) {
        let mut def = self.agent_draft.to_definition();
        if self.agent_draft.editing_id.is_none() {
            while self.agents.iter().any(|a| a.id == def.id) {
                def.id = crate::types::agent_id_from_name(&def.name);
            }
        }
        let id = def.id.clone();
        match self.agents.iter_mut().find(|a| a.id == id) {
            Some(existing) => *existing = def,
            None => self.agents.push(def),
        }
        self.persist_agents();
        self.selected_agent = Some(id);
    }

    /// Remove the agent currently being edited; clears the selection if it
    /// pointed at that agent.
    pub(crate) fn delete_selected_agent(&mut self) {
        let Some(id) = self.agent_draft.editing_id.clone() else {
            return;
        };
        self.agents.retain(|a| a.id != id);
        if self.selected_agent.as_deref() == Some(id.as_str()) {
            self.selected_agent = None;
        }
        self.agent_draft = AgentDraft::new();
        self.persist_agents();
    }

    /// Write the current agent list to the store.
    pub(crate) fn persist_agents(&mut self) {
        let store = AgentStore::new(PathBuf::from(&self.session_dir));
        if let Err(e) = store.save(&self.agents) {
            tracing::warn!(%e, "failed to persist agents");
        }
    }
}
