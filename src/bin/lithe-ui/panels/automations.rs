use crate::*;

impl LitheApp {
    pub(crate) fn automations_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Automations");
        ui.separator();

        ui.horizontal_wrapped(|ui| {
            if ui.button("New").clicked() {
                self.automation.editor = Some(AutomationDraft::new());
            }
            if ui.button("Refresh").clicked() {
                self.refresh_automations();
            }
        });

        self.render_automation_editor(ui);
        let (to_delete, to_toggle) = self.render_automation_list(ui);
        if let Some((i, enabled)) = to_toggle {
            self.automation.list[i].enabled = enabled;
            self.save_automations_now();
        }
        if let Some(id) = to_delete {
            self.delete_automation(&id);
        }
    }

    /// Editor form for a new automation; no-op when no draft is open (L25).
    fn render_automation_editor(&mut self, ui: &mut egui::Ui) {
        let Some(draft) = &mut self.automation.editor else {
            return;
        };
        ui.separator();
        ui.strong("New automation");
        ui.horizontal_wrapped(|ui| {
            ui.label("Name:");
            ui.add(
                egui::TextEdit::singleline(&mut draft.name)
                    .hint_text("e.g. Morning summary")
                    .desired_width(AUTOMATION_NAME_WIDTH),
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Prompt:");
            ui.add(
                egui::TextEdit::multiline(&mut draft.prompt)
                    .hint_text("prompt to send")
                    .desired_rows(2)
                    .desired_width(AUTOMATION_PROMPT_WIDTH),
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
                            lithe_rs::proxy::delay::DelayUnit::Seconds,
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
            let was_datetime = draft.use_datetime;
            ui.checkbox(&mut draft.use_datetime, "At UTC datetime:");
            if draft.use_datetime {
                if !was_datetime && draft.datetime.is_empty() {
                    draft.datetime = lithe_rs::proxy::scheduler::utc_now_datetime_string();
                }
                let invalid = !draft.datetime.is_empty()
                    && lithe_rs::proxy::scheduler::parse_utc_datetime(&draft.datetime).is_none();
                let mut field =
                    egui::TextEdit::singleline(&mut draft.datetime).hint_text(DATETIME_FORMAT_HINT);
                if invalid {
                    field = field.text_color(egui::Color32::RED);
                }
                if ui.add(field).changed() {
                    draft.datetime = autofill_datetime_separators(&draft.datetime);
                }
            }
        });
        ui.checkbox(&mut draft.target_new, "Create a new conversation each run");
        if !draft.target_new {
            ui.horizontal_wrapped(|ui| {
                ui.label("Target conversation:");
                let metas = self.store.list();
                let selected_text = match &draft.target_session_id {
                    Some(id) => {
                        metas
                            .iter()
                            .find(|m| &m.id == id)
                            .map(|m| m.title.clone())
                            .unwrap_or_else(|| id.clone())
                    },
                    None if draft.target_oldest => "(oldest)".to_string(),
                    None => "(newest)".to_string(),
                };
                egui::ComboBox::from_id_salt("automation_target_session")
                    .selected_text(selected_text)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                draft.target_session_id.is_none() && !draft.target_oldest,
                                "(newest)",
                            )
                            .clicked()
                        {
                            draft.target_session_id = None;
                            draft.target_oldest = false;
                        }
                        if ui
                            .selectable_label(
                                draft.target_session_id.is_none() && draft.target_oldest,
                                "(oldest)",
                            )
                            .clicked()
                        {
                            draft.target_session_id = None;
                            draft.target_oldest = true;
                        }
                        for meta in &metas {
                            if ui
                                .selectable_label(
                                    draft.target_session_id.as_deref() == Some(meta.id.as_str()),
                                    &meta.title,
                                )
                                .clicked()
                            {
                                draft.target_session_id = Some(meta.id.clone());
                            }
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
                self.automation.editor = None;
            }
        });
        ui.separator();
    }

    /// List of saved automations with per-row enable/disable and delete; the
    /// actions are deferred and returned so the list borrow ends before apply
    /// (L25).
    fn render_automation_list(
        &mut self,
        ui: &mut egui::Ui,
    ) -> (Option<String>, Option<(usize, bool)>) {
        let mut to_delete: Option<String> = None;
        let mut to_toggle: Option<(usize, bool)> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (i, automation) in self.automation.list.iter().enumerate() {
                ui.group(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        let mut enabled = automation.enabled;
                        if ui.checkbox(&mut enabled, "").changed() {
                            to_toggle = Some((i, enabled));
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
                            match automation.times.first() {
                                Some(&t) => {
                                    format!(
                                        "at {} UTC ({} more)",
                                        lithe_rs::proxy::scheduler::format_utc(t),
                                        automation.times.len()
                                    )
                                },
                                None => "no schedule".to_string(),
                            }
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
            if self.automation.list.is_empty() && self.automation.editor.is_none() {
                ui.weak("No automations yet — create one with New.");
            }
        });
        (to_delete, to_toggle)
    }
}
