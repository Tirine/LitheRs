use crate::*;

impl LitheApp {
    pub(crate) fn workspace_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Workspace");
        ui.separator();
        // The whole body scrolls as one unit so the tree, diffs, and pending
        // changes stay reachable on short panels.
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(ui.available_height())
            .show(ui, |ui| {
                // The workspace root is set once at startup; clone the cached
                // copy so the panel needs no agent-state lock for it. Pending
                // edits stay an Arc bump (M11).
                let workspace_root = self.workspace.root.clone();
                let pending = self.agent_state.lock().unwrap().pending_edits.clone();
                ui.label(format!("Root: {:?}", workspace_root));
                ui.separator();
                // Active working set: a cached snapshot recomputed only when
                // agent events are appended (M12). Clicking a row opens it in
                // the editor.
                if self.timeline.working_set_cache.is_none() {
                    self.timeline.working_set_cache = Some(Arc::new(
                        lithe_rs::proxy::agent::working_files(self.timeline.events.iter()),
                    ));
                }
                let working = self.timeline.working_set_cache.clone().unwrap();
                ui.heading(format!("Working Set ({})", working.len()));
                if working.is_empty() {
                    ui.weak("Open a file to add it to the working set");
                } else {
                    for file in working.iter() {
                        let badge = tool_kind_badge(file.kind);
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(badge.color, badge.label);
                            if ui
                                .small_button(&file.path)
                                .on_hover_text(&file.path)
                                .clicked()
                            {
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
                    let mut notify = self.notify_os_on_change;
                    if ui
                        .checkbox(&mut notify, "OS notification on change")
                        .changed()
                    {
                        self.notify_os_on_change = notify;
                        self.persist_ui_state();
                    }
                    if !self.workspace.git_status.is_repo {
                        ui.weak("not a git repository");
                    }
                });
                ui.separator();
                let status_map = self.workspace.git_entries.clone();
                self.show_tree(ui, &workspace_root, "", &status_map);

                // Multi-file diff view (66.2): unified diffs for tracked
                // changes.
                ui.separator();
                let diff_count = self.workspace.diffs.len();
                ui.collapsing(format!("Diffs ({diff_count})"), |ui| {
                    if diff_count == 0 {
                        ui.weak("No tracked changes — make an edit to see a diff");
                        return;
                    }
                    for (i, file_diff) in self.workspace.diffs.iter().enumerate() {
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

                // Git-staged files (index): listed separately from agent edits
                // so `git add` shows up here, with unstage actions.
                ui.separator();
                let staged =
                    lithe_rs::proxy::agent::git_status::staged_paths(&self.workspace.git_status);
                ui.collapsing(format!("Staged (git) ({})", staged.len()), |ui| {
                    if staged.is_empty() {
                        ui.weak("nothing staged");
                        return;
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("Unstage all").clicked() {
                            self.unstage_paths(staged.clone());
                        }
                    });
                    ui.separator();
                    for path in staged {
                        ui.push_id(&path, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(GIT_STAGED_COLOR, "+");
                                ui.monospace(path.display().to_string());
                                if ui.small_button("Unstage").clicked() {
                                    self.unstage_paths(vec![path.clone()]);
                                }
                            });
                        });
                    }
                });

                // Pending file edits staged by the agent (66.3): apply/revert
                // per file.
                ui.separator();
                let entries = pending.list();
                ui.collapsing(format!("Agent edits ({})", entries.len()), |ui| {
                    if entries.is_empty() {
                        ui.weak("no agent edits");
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
            });
    }
}
