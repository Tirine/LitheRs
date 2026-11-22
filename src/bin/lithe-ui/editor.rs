use crate::*;

impl LitheApp {
    /// Render the workspace file tree lazily: only directories in
    /// `expanded_dirs` are read and listed; all others are collapsed. Each
    /// expansion reads that directory on demand (no preload).
    pub(crate) fn show_tree(
        &mut self,
        ui: &mut egui::Ui,
        root: &std::path::Path,
        rel: &str,
        status: &HashMap<PathBuf, FileStatus>,
    ) {
        let Ok(entries) = lithe_rs::proxy::agent::read_dir_entries(root, rel) else {
            return;
        };
        for entry in entries {
            let key = entry.rel_path.to_string_lossy().into_owned();
            if entry.is_dir {
                let open = self.expanded_dirs.contains(&key);
                let label = if open { "▼" } else { "▶" };
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button(label).clicked() {
                        if open {
                            self.expanded_dirs.remove(&key);
                        } else {
                            self.expanded_dirs.insert(key.clone());
                        }
                    }
                    if let Some(file_status) = status.get(&entry.rel_path).copied() {
                        self.git_marker(ui, file_status);
                    }
                    ui.label(format!("📁 {}", entry.name));
                });
                if open {
                    ui.indent(&key, |ui| {
                        self.show_tree(ui, root, &key, status);
                    });
                }
            } else {
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("📄").clicked() {
                        self.open_file_by_path(&key);
                    }
                    if let Some(file_status) = status.get(&entry.rel_path).copied() {
                        self.git_marker(ui, file_status);
                    }
                    if self.highlight_path.as_deref() == Some(key.as_str()) {
                        ui.label(
                            egui::RichText::new(entry.name.clone())
                                .background_color(SEARCH_CURRENT_BACKGROUND),
                        );
                    } else {
                        ui.weak(entry.name.clone());
                    }
                });
            }
        }
    }

    /// Open a workspace-relative file in the editor (mirrors the tree's file
    /// button), expand its parent directories in the tree, and remember it as
    /// the highlighted path. Uses the same read path as the `read_file` tool.
    pub(crate) fn open_file_by_path(&mut self, path: &str) {
        let root = self.agent_state.lock().unwrap().workspace_root.clone();
        let read = lithe_rs::proxy::agent::ReadFileTool::new(root);
        match read.execute(&json!({"path": path})) {
            Ok(text) => {
                tracing::debug!(path, len = text.len(), "open file in editor");
                self.open_file = Some(path.to_string());
                self.edited_content = text;
                self.open_file_line = None;
                self.pending_editor_scroll_line = None;
            },
            Err(e) => {
                tracing::warn!(path, error = %e, "failed to open file in editor");
                self.open_file = Some(path.to_string());
                self.edited_content = format!("# Error reading file\n{e}");
                self.open_file_line = None;
                self.pending_editor_scroll_line = None;
            },
        }
        let components: Vec<&str> = path.split('/').collect();
        let mut prefix = String::new();
        for component in &components[..components.len().saturating_sub(1)] {
            if component.is_empty() {
                continue;
            }
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(component);
            self.expanded_dirs.insert(prefix.clone());
        }
        self.highlight_path = Some(path.to_string());
    }

    /// Render the git status marker for a file-tree entry.
    pub(crate) fn git_marker(&self, ui: &mut egui::Ui, status: FileStatus) {
        let (glyph, color) = match display_kind(status) {
            Some(StatusKind::Staged) => ("+", GIT_STAGED_COLOR),
            Some(StatusKind::Modified) => ("M", GIT_MODIFIED_COLOR),
            Some(StatusKind::Untracked) => ("?", GIT_UNTRACKED_COLOR),
            None => return,
        };
        ui.colored_label(color, glyph);
    }

    /// Open a referenced file in the editor (resolving relative paths against
    /// the workspace root) and remember the target line if one was given.
    pub(crate) fn open_file_at(&mut self, reference: &FileReference) {
        let root = self.agent_state.lock().unwrap().workspace_root.clone();
        let candidate = PathBuf::from(&reference.path);
        let resolved = if candidate.is_absolute() {
            candidate
        } else {
            root.join(candidate)
        };
        match std::fs::read_to_string(&resolved) {
            Ok(text) => {
                tracing::debug!(
                    path = %reference.path,
                    resolved = %resolved.display(),
                    len = text.len(),
                    "open referenced file in editor"
                );
                self.open_file = Some(reference.path.clone());
                self.edited_content = text;
                self.open_file_line = reference.line;
                self.pending_editor_scroll_line = reference.line;
            },
            Err(e) => {
                tracing::warn!(
                    path = %reference.path,
                    error = %e,
                    "failed to open referenced file"
                );
            },
        }
    }

    pub(crate) fn file_editor(&mut self, ui: &mut egui::Ui) {
        // File editor (shown when a file is open).
        if self.open_file.is_some() {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                let title = match (&self.open_file, self.open_file_line) {
                    (Some(path), Some(line)) => format!("{path}:{line}"),
                    (Some(path), None) => path.clone(),
                    _ => String::new(),
                };
                ui.strong(title);
                if ui.button("Close").clicked() {
                    self.open_file = None;
                    self.open_file_line = None;
                    self.edited_content.clear();
                }
                if ui.button("Save").clicked() {
                    let root = self.agent_state.lock().unwrap().workspace_root.clone();
                    let write = lithe_rs::proxy::agent::WriteFileTool::new(root);
                    let path = self.open_file.clone().unwrap_or_default();
                    match write.execute(&json!({"path": path, "content": self.edited_content})) {
                        Ok(_) => {
                            self.messages.push(Message {
                                role:       "system".to_string(),
                                content:    format!("Saved {path}"),
                                reasoning:  None,
                                tool_calls: Vec::new(),
                            });
                            self.mark_messages_changed();
                            self.save_history();
                        },
                        Err(e) => {
                            self.messages.push(Message {
                                role:       "system".to_string(),
                                content:    format!("Save failed: {e}"),
                                reasoning:  None,
                                tool_calls: Vec::new(),
                            });
                            self.mark_messages_changed();
                        },
                    }
                }
            });
            let mut content = std::mem::take(&mut self.edited_content);

            // Jump to a requested line once when a file is opened via a
            // reference (R16). The TextEdit stores its cursor state only after
            // the first render, so the jump applies on the frame after open.
            let editor_id = ui.scope_id().with("file_editor_text");
            let mut just_jumped = false;
            if let Some(line) = self.pending_editor_scroll_line
                && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), editor_id)
            {
                let byte_idx = line_start_byte_index(&content, line);
                let char_offset = content[..byte_idx.min(content.len())].chars().count();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(char_offset),
                    )));
                egui::TextEdit::store_state(ui.ctx(), editor_id, state);
                self.pending_editor_scroll_line = None;
                just_jumped = true;
            }

            // Fill the pane above the input area (the message list is hidden
            // while a file is open, so this is most of the central panel).
            let editor_max_height =
                (ui.available_height() - FILE_EDITOR_BOTTOM_RESERVE).max(FILE_EDITOR_HEIGHT);
            let selection = egui::ScrollArea::vertical()
                .id_salt("file_editor_scroll")
                .max_height(editor_max_height)
                .show(ui, |ui| {
                    // Size the editor to fill the scroll viewport so a file is
                    // readable across the pane rather than a few lines.
                    let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
                    let desired_rows =
                        ((editor_max_height - 8.0) / row_height).floor().max(8.0) as usize;
                    let output = egui::TextEdit::multiline(&mut content)
                        .id(editor_id)
                        .code_editor()
                        .desired_rows(desired_rows)
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    if just_jumped && let Some(cursor) = output.cursor_range {
                        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
                        let rect = egui::text_selection::text_cursor_state::cursor_rect(
                            &output.galley,
                            &cursor.primary,
                            row_height,
                        )
                        .translate(output.galley_pos.to_vec2());
                        ui.scroll_to_rect(rect, None);
                    }
                    // The current selection for the "+ Selection" context
                    // button (70.1): `None` when the editor
                    // reports no cursor range
                    // yet, `Some(None)` when the cursor is a caret, and
                    // `Some(Some(_))` for a real selection.
                    output.cursor_range.map(|range| {
                        let (a, b) = (range.primary.index, range.secondary.index);
                        if a == b {
                            None
                        } else {
                            let lo: usize = a.min(b).into();
                            let hi: usize = a.max(b).into();
                            Some(content.chars().skip(lo).take(hi - lo).collect())
                        }
                    })
                })
                .inner;
            self.edited_content = content;
            // Carry the previous selection across frames: replace it only when
            // the editor reports a real (non-collapsed) selection, clear it
            // when the selection collapses to a caret, and leave it untouched
            // while the editor has no cursor state (e.g. while the user is
            // interacting with the toolbar and context buttons).
            if let Some(sel) = selection {
                self.editor_selection = sel;
            }
            ui.separator();
        }
    }
}
