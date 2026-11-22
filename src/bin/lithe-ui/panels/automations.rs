use crate::*;

impl LitheApp {
    pub(crate) fn automations_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Automations");
        ui.separator();

        ui.horizontal_wrapped(|ui| {
            if ui.button("New").clicked() {
                self.automation_editor = Some(AutomationDraft::new());
            }
            if ui.button("Refresh").clicked() {
                self.refresh_automations();
            }
        });

        // Editor form for a new automation.
        if let Some(draft) = &mut self.automation_editor {
            ui.separator();
            ui.strong("New automation");
            ui.horizontal_wrapped(|ui| {
                ui.label("Name:");
                ui.add(
                    egui::TextEdit::singleline(&mut draft.name)
                        .hint_text("e.g. Morning summary")
                        .desired_width(160.0),
                );
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Prompt:");
                ui.add(
                    egui::TextEdit::multiline(&mut draft.prompt)
                        .hint_text("prompt to send")
                        .desired_rows(2)
                        .desired_width(220.0),
                );
            });
            ui.checkbox(&mut draft.enabled, "Enabled");

            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut draft.use_interval, "Interval:");
                if draft.use_interval {
                    ui.add(
                        egui::DragValue::new(&mut draft.interval_value)
                            .range(1..=lithe_rs::proxy::delay::MAX_DELAY_VALUE),
                    );
                    egui::ComboBox::from_id_salt("automation_interval_unit")
                        .selected_text(lithe_rs::proxy::delay::delay_unit_label(
                            draft.interval_unit,
                        ))
                        .show_ui(ui, |ui| {
                            for unit in [
                                lithe_rs::proxy::delay::DelayUnit::Minutes,
                                lithe_rs::proxy::delay::DelayUnit::Hours,
                                lithe_rs::proxy::delay::DelayUnit::Days,
                            ] {
                                ui.selectable_value(
                                    &mut draft.interval_unit,
                                    unit,
                                    lithe_rs::proxy::delay::delay_unit_label(unit),
                                );
                            }
                        });
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut draft.use_datetime, "At UTC datetime:");
                if draft.use_datetime {
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.datetime)
                            .hint_text("YYYY-MM-DDTHH:MM[:SS]Z"),
                    );
                }
            });
            ui.checkbox(&mut draft.target_new, "Create a new conversation each run");
            if !draft.target_new {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Target conversation:");
                    let metas = self.store.list();
                    let ids: Vec<String> = metas.iter().map(|m| m.id.clone()).collect();
                    let current = draft.target_session_id.clone().unwrap_or_default();
                    egui::ComboBox::from_id_salt("automation_target_session")
                        .selected_text(if current.is_empty() {
                            "(oldest)".to_string()
                        } else {
                            current
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut draft.target_session_id, None, "(oldest)");
                            for id in ids {
                                let label = metas
                                    .iter()
                                    .find(|m| m.id == id)
                                    .map(|m| m.title.clone())
                                    .unwrap_or_default();
                                ui.selectable_value(
                                    &mut draft.target_session_id,
                                    Some(id.clone()),
                                    label,
                                );
                            }
                        });
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Mode:");
                egui::ComboBox::from_id_salt("automation_mode")
                    .selected_text(match draft.mode {
                        lithe_rs::proxy::automation::AutomationMode::Chat => "Chat",
                        lithe_rs::proxy::automation::AutomationMode::Agent => "Agent",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut draft.mode,
                            lithe_rs::proxy::automation::AutomationMode::Chat,
                            "Chat",
                        );
                        ui.selectable_value(
                            &mut draft.mode,
                            lithe_rs::proxy::automation::AutomationMode::Agent,
                            "Agent",
                        );
                    });
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Save").clicked()
                    && let Err(e) = self.save_automation_draft()
                {
                    ui.label(format!("Error: {e}"));
                }
                if ui.button("Cancel").clicked() {
                    self.automation_editor = None;
                }
            });
            ui.separator();
        }

        let mut to_delete: Option<String> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for automation in self.automations.clone() {
                ui.group(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        let mut enabled = automation.enabled;
                        if ui.checkbox(&mut enabled, "").changed() {
                            if let Some(a) =
                                self.automations.iter_mut().find(|a| a.id == automation.id)
                            {
                                a.enabled = enabled;
                            }
                            self.save_automations_now();
                        }
                        ui.strong(&automation.name);
                        if ui.small_button("Delete").clicked() {
                            to_delete = Some(automation.id.clone());
                        }
                    });
                    let schedule = match (automation.interval_secs, automation.times.is_empty()) {
                        (Some(secs), _) => {
                            format!(
                                "every {}",
                                lithe_rs::proxy::delay::format_interval_secs(secs)
                            )
                        },
                        (None, false) => {
                            let t = automation.times[0];
                            format!(
                                "at {} UTC ({} more)",
                                lithe_rs::proxy::scheduler::format_utc(t),
                                automation.times.len()
                            )
                        },
                        (None, true) => "no schedule".to_string(),
                    };
                    ui.weak(format!(
                        "{schedule} · {}",
                        match automation.mode {
                            lithe_rs::proxy::automation::AutomationMode::Chat => "chat",
                            lithe_rs::proxy::automation::AutomationMode::Agent => {
                                "agent"
                            },
                        }
                    ));
                    ui.label(&automation.prompt);
                    if !automation.enabled {
                        ui.weak("(disabled)");
                    }
                });
                ui.add_space(4.0);
            }
            if self.automations.is_empty() && self.automation_editor.is_none() {
                ui.weak("No automations yet — create one with New.");
            }
        });
        if let Some(id) = to_delete {
            self.delete_automation(&id);
        }
    }
}
