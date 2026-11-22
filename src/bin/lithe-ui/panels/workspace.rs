use crate::*;

impl LitheApp {
    pub(crate) fn workspace_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Workspace");
        ui.separator();
        let workspace_root = self.agent_state.lock().unwrap().workspace_root.clone();
        ui.label(format!("Root: {:?}", workspace_root));
        ui.separator();
        // Active working set: files opened/read/written by the current agent
        // run, most recent first. Clicking a row opens it in the editor.
        let working = lithe_rs::proxy::agent::working_files(self.agent_events.iter());
        ui.heading(format!("Working Set ({})", working.len()));
        if working.is_empty() {
            ui.weak("no files touched yet");
        } else {
            for file in &working {
                let (badge, color) = tool_kind_badge(file.kind);
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(color, badge);
                    if ui.small_button(&file.path).clicked() {
                        self.open_file_by_path(&file.path);
                    }
                });
            }
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui.button("Refresh git status").clicked() {
                self.request_workspace_refresh();
            }
            if !self.git_status.is_repo {
                ui.weak("not a git repository");
            }
        });
        ui.separator();
        let status_map = self.git_status.entries.clone();
        egui::ScrollArea::vertical().show(ui, |ui| {
            self.show_tree(ui, &workspace_root, "", &status_map);
        });

        // Multi-file diff view (66.2): unified diffs for tracked changes.
        ui.separator();
        let diff_count = self.git_diffs.len();
        ui.collapsing(format!("Diffs ({diff_count})"), |ui| {
            if diff_count == 0 {
                ui.weak("no tracked changes");
                return;
            }
            for (i, file_diff) in self.git_diffs.iter().enumerate() {
                let path_display = file_diff.path.display().to_string();
                ui.push_id((i, "diff"), |ui| {
                    ui.collapsing(path_display, |ui| {
                        let diff = file_diff.diff.as_str();
                        ui.horizontal_wrapped(|ui| {
                            if ui.small_button("Copy").clicked() {
                                ui.ctx().copy_text(diff.to_owned());
                            }
                        });
                        egui::ScrollArea::horizontal().show(ui, |ui| {
                            ui.monospace(diff);
                        });
                    });
                });
            }
        });

        // Pending file edits staged by the agent (66.3): apply/revert per file.
        ui.separator();
        let pending = self.agent_state.lock().unwrap().pending_edits.clone();
        let entries = pending.list();
        ui.collapsing(format!("Pending changes ({})", entries.len()), |ui| {
            if entries.is_empty() {
                ui.weak("no staged edits");
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Apply all").clicked() {
                    for entry in &entries {
                        if let Err(error) = pending.apply(&entry.path, &workspace_root) {
                            tracing::warn!(
                                action = "apply_pending_all",
                                error = %error,
                                "pending edit failed"
                            );
                        }
                    }
                }
                if ui.small_button("Revert all").clicked() {
                    pending.clear();
                }
            });
            ui.separator();
            for entry in entries {
                ui.push_id(&entry.path, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.monospace(&entry.path);
                        if entry.original_content.is_none() {
                            ui.weak("new file");
                        }
                        if ui.small_button("Apply").clicked()
                            && let Err(error) = pending.apply(&entry.path, &workspace_root)
                        {
                            tracing::warn!(
                                action = "apply_pending",
                                error = %error,
                                "pending edit failed"
                            );
                        }
                        if ui.small_button("Revert").clicked() {
                            pending.revert(&entry.path);
                        }
                    });
                });
            }
        });
    }
}
