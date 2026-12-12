//! Session-level tool selection and presets (Phase 84).

use crate::*;

/// Tool preset categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolPreset {
    All,
    ReadOnly,
    SingleAgent,
    Custom,
}

impl ToolPreset {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::ReadOnly => "Read-only",
            Self::SingleAgent => "Single-agent",
            Self::Custom => "Custom",
        }
    }
}

/// Return tool names excluded by the Read-only preset.
pub(crate) fn readonly_excluded_tools() -> &'static [&'static str] {
    &["write_file", "run_command"]
}

/// Return tool names excluded by the Single-agent preset.
pub(crate) fn single_agent_excluded_tools() -> &'static [&'static str] { &["board", "file_claim"] }

/// Determine which preset matches the given session tools against the all-tools
/// list.
pub(crate) fn detect_tool_preset(
    session_tools: &Option<Vec<String>>,
    all_tools: &[String],
) -> ToolPreset {
    let Some(tools) = session_tools else {
        return ToolPreset::All;
    };
    if tools.len() == all_tools.len() && all_tools.iter().all(|t| tools.contains(t)) {
        return ToolPreset::All;
    }
    let ro_exc = readonly_excluded_tools();
    let is_ro = all_tools.iter().all(|t| {
        let excluded = ro_exc.contains(&t.as_str());
        tools.contains(t) != excluded // present iff not excluded
    });
    if is_ro {
        return ToolPreset::ReadOnly;
    }
    let sa_exc = single_agent_excluded_tools();
    let is_sa = all_tools.iter().all(|t| {
        let excluded = sa_exc.contains(&t.as_str());
        tools.contains(t) != excluded
    });
    if is_sa {
        return ToolPreset::SingleAgent;
    }
    ToolPreset::Custom
}

impl LitheApp {
    /// Render the session-tool-restrictions window (Phase 84). Drawn as a
    /// floating window so the skills panel's width is not affected.
    pub(crate) fn session_tools_window(&mut self, ctx: &egui::Context) {
        let mut open = self.session_tools_open;
        if open {
            egui::Window::new("Session Tools")
                .open(&mut open)
                .default_width(360.0)
                .show(ctx, |ui| {
                    let all_tools = self.tool_names();
                    let current_preset = detect_tool_preset(&self.session_tools, &all_tools);

                    ui.horizontal(|ui| {
                        ui.label("Preset:");
                        let mut changed_preset = None;
                        egui::ComboBox::from_id_salt("session_tool_preset_combo")
                            .selected_text(current_preset.name())
                            .show_ui(ui, |ui| {
                                for p in [
                                    ToolPreset::All,
                                    ToolPreset::ReadOnly,
                                    ToolPreset::SingleAgent,
                                ] {
                                    if ui.selectable_label(current_preset == p, p.name()).clicked()
                                    {
                                        changed_preset = Some(p);
                                    }
                                }
                            });
                        if let Some(p) = changed_preset {
                            match p {
                                ToolPreset::All => {
                                    self.session_tools = None;
                                },
                                ToolPreset::ReadOnly => {
                                    let exc = readonly_excluded_tools();
                                    self.session_tools = Some(
                                        all_tools
                                            .iter()
                                            .filter(|t| !exc.contains(&t.as_str()))
                                            .cloned()
                                            .collect(),
                                    );
                                },
                                ToolPreset::SingleAgent => {
                                    let exc = single_agent_excluded_tools();
                                    self.session_tools = Some(
                                        all_tools
                                            .iter()
                                            .filter(|t| !exc.contains(&t.as_str()))
                                            .cloned()
                                            .collect(),
                                    );
                                },
                                ToolPreset::Custom => {},
                            }
                            self.persist_session_tool_selection();
                        }
                    });

                    ui.add_space(4.0);
                    ui.separator();
                    let mut tools_changed = false;
                    let mut active_tools: Vec<String> = match &self.session_tools {
                        Some(list) => list.clone(),
                        None => all_tools.clone(),
                    };
                    for tool in &all_tools {
                        let mut enabled = active_tools.contains(tool);
                        if ui.checkbox(&mut enabled, tool).changed() {
                            tools_changed = true;
                            if enabled {
                                if !active_tools.contains(tool) {
                                    active_tools.push(tool.clone());
                                }
                            } else {
                                active_tools.retain(|t| t != tool);
                            }
                        }
                    }
                    if tools_changed {
                        if active_tools.len() == all_tools.len() {
                            self.session_tools = None;
                        } else {
                            active_tools.sort();
                            self.session_tools = Some(active_tools);
                        }
                        self.persist_session_tool_selection();
                    }
                    if self.session_tools.is_none() {
                        ui.weak(format!("Effective: all {} tools", all_tools.len()));
                    } else {
                        ui.weak(format!(
                            "Effective: {} of {} tools",
                            self.session_tools.as_ref().map_or(0, Vec::len),
                            all_tools.len()
                        ));
                    }
                });
        }
        self.session_tools_open = open;
    }

    /// Persist the current session tool restriction (the run path applies it
    /// per-run in `spawn_agent_run`; the shared agent-state registry stays
    /// full so switching sessions can always widen again).
    pub(crate) fn persist_session_tool_selection(&mut self) { self.persist_session_settings(); }

    /// Tool names the current session allows, for display: the session's own
    /// list when restricted, otherwise every registered tool.
    pub(crate) fn effective_tool_names(&self) -> Vec<String> {
        match &self.session_tools {
            Some(list) => list.clone(),
            None => self.tool_names(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_tool_preset() {
        let all = vec![
            "read_file".to_string(),
            "write_file".to_string(),
            "run_command".to_string(),
            "board".to_string(),
        ];
        assert_eq!(detect_tool_preset(&None, &all), ToolPreset::All);
        assert_eq!(
            detect_tool_preset(&Some(all.clone()), &all),
            ToolPreset::All
        );

        let ro = vec!["read_file".to_string(), "board".to_string()];
        assert_eq!(detect_tool_preset(&Some(ro), &all), ToolPreset::ReadOnly);

        let sa = vec![
            "read_file".to_string(),
            "write_file".to_string(),
            "run_command".to_string(),
        ];
        assert_eq!(detect_tool_preset(&Some(sa), &all), ToolPreset::SingleAgent);
    }
}
