use crate::*;

impl LitheApp {
    pub(crate) fn sessions_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Sessions");
        ui.separator();
        // The whole body scrolls as one unit so the rename controls, global
        // search, and config view stay reachable on short panels.
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(ui.available_height())
            .show(ui, |ui| {
                // New + delete buttons. Rename is inline below when active.
                ui.horizontal(|ui| {
                    if ui.button("New").clicked() {
                        let id = self.store.create("Untitled");
                        self.switch_session(&id);
                    }
                    if ui.button("Delete").clicked()
                        && let Some(id) = self.current_session_id.clone()
                    {
                        self.store.delete(&id);
                        self.current_session_id = None;
                        if let Some(next) = self.store.list().first().map(|m| m.id.clone()) {
                            self.switch_session(&next);
                        } else {
                            let id = self.store.create("Untitled");
                            self.messages.clear();
                            self.mark_messages_changed();
                            self.current_session_id = Some(id);
                            self.scratchpad.clear();
                            self.scratchpad_dirty = false;
                        }
                    }
                });

                self.render_session_controls(ui);
                ui.separator();
                self.render_session_list(ui);
                ui.separator();
                self.render_global_search(ui);
                ui.separator();
                self.render_config_view(ui);
            });
    }

    /// Inline session rename editor plus the Rename toggle (L25).
    fn render_session_controls(&mut self, ui: &mut egui::Ui) {
        if self.renaming_session {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.rename_buffer)
                    .hint_text("New session name")
                    .desired_width(SESSION_RENAME_WIDTH),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Some(id) = self.current_session_id.clone() {
                    self.store.rename(&id, self.rename_buffer.trim());
                }
                self.renaming_session = false;
            }
        }
        if ui.button("Rename").clicked() {
            self.renaming_session = !self.renaming_session;
            if self.renaming_session {
                self.rename_buffer = self
                    .current_session_id
                    .clone()
                    .and_then(|id| {
                        self.store
                            .list()
                            .into_iter()
                            .find(|m| m.id == id)
                            .map(|m| m.title)
                    })
                    .unwrap_or_default();
            }
        }
    }

    /// Lazy conversation list: metadata only. Show
    /// `session_list_visible_count` newest sessions; "Show
    /// more" reveals `session_list_page_size` more (L25).
    fn render_session_list(&mut self, ui: &mut egui::Ui) {
        let metas = self.store.list();
        let visible_count = metas.len().min(self.session_list_visible_count);
        for meta in metas.iter().take(visible_count) {
            let is_current = self.current_session_id.as_deref() == Some(&meta.id);
            if ui.selectable_label(is_current, &meta.title).clicked() {
                self.switch_session(&meta.id);
            }
            // Short last-message preview under the title so rows with the
            // same name (e.g. two "Untitled" sessions) stay distinguishable
            // (74.5.3). Computed on demand and cached per session.
            if let Some(preview) = self.session_preview(meta) {
                ui.weak(egui::RichText::new(preview).small());
            }
        }
        if metas.len() > visible_count
            && ui
                .button(format!("Show more… ({} more)", metas.len() - visible_count))
                .clicked()
        {
            self.session_list_visible_count += self.session_list_page_size;
        }
    }

    /// Last-message preview for a session, loaded on demand and cached per id.
    /// The cache entry is validated against the meta's MRU index, so it is
    /// invalidated as soon as the session changes; bounded to a few listed
    /// sessions (74.5.3).
    fn session_preview(&mut self, meta: &SessionMeta) -> Option<String> {
        if let Some((updated, text)) = self.session_preview_cache.get(&meta.id) {
            if *updated == meta.updated {
                return Some(text.clone());
            }
        }
        let preview = self.store.load(&meta.id).into_iter().next_back().map(|m| {
            match truncate_chars(&m.content, SESSION_PREVIEW_LEN) {
                std::borrow::Cow::Borrowed(_) => m.content,
                std::borrow::Cow::Owned(head) => format!("{head}…"),
            }
        })?;
        if self.session_preview_cache.len() >= SESSION_PREVIEW_CACHE_MAX {
            self.session_preview_cache.clear();
        }
        self.session_preview_cache
            .insert(meta.id.clone(), (meta.updated, preview.clone()));
        Some(preview)
    }

    /// Global search across all conversations (on-demand, no preload).
    /// Results open the owning session at the hit (L25).
    fn render_global_search(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Search all sessions", |ui| {
            ui.horizontal_wrapped(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.search.global_query)
                        .hint_text("search all conversations")
                        .desired_width(GLOBAL_SEARCH_WIDTH),
                );
                if resp.changed() {
                    self.recompute_global_search();
                }
                if ui
                    .checkbox(&mut self.search.global_regex, "Regex")
                    .changed()
                {
                    self.recompute_global_search();
                }
            });
            if !self.search.global_query.trim().is_empty() {
                if self.search.global_hits.is_empty() {
                    ui.weak("no matches");
                } else {
                    ui.weak(format!("{} hit(s)", self.search.global_hits.len()));
                    let mut hit_to_open: Option<usize> = None;
                    for (i, hit) in self.search.global_hits.iter().enumerate() {
                        let label = format!(
                            "{} · msg {} · {}",
                            hit.session_title, hit.message_index, hit.snippet
                        );
                        if ui.selectable_label(false, label).clicked() {
                            hit_to_open = Some(i);
                        }
                    }
                    if let Some(i) = hit_to_open {
                        let hit = self.search.global_hits[i].clone();
                        self.jump_to_global_hit(&hit);
                    }
                }
            }
        });
    }

    /// Read-only effective-config view with a hot-reload trigger. The snapshot
    /// is rendered from the live `Config` behind the state lock, so it
    /// reflects the last applied reload (L25).
    fn render_config_view(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Config", |ui| {
            egui::ScrollArea::horizontal().show(ui, |ui| {
                let lines = {
                    let snapshot = self.state.0.config.read().unwrap();
                    lithe_rs::proxy::config_view::config_snapshot_lines(&snapshot)
                };
                for line in lines {
                    ui.monospace(line);
                }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui.button("Reload").clicked() {
                    self.reload_status = self.trigger_reload();
                }
                if ui.button("Copy").clicked() {
                    let text = {
                        let snapshot = self.state.0.config.read().unwrap();
                        lithe_rs::proxy::config_view::config_snapshot_lines(&snapshot).join("\n")
                    };
                    ui.ctx().copy_text(text);
                }
            });
            if !self.reload_status.is_empty() {
                ui.weak(&self.reload_status);
            }
        });
    }
}
