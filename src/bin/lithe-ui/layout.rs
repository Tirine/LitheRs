use {crate::*, lithe_proxy::proxy::panels};

impl LitheApp {
    /// Render the full application UI. Extracted from `eframe::App::ui`
    /// so an `egui_kittest` harness drives the exact real code path.
    pub(crate) fn ui_body(&mut self, ui: &mut egui::Ui) {
        // Poll output channel non-blockingly.
        if self.poll_output_events() {
            self.finish_turn();
        }

        self.drain_background();

        egui::Panel::top("toolbar").show(ui, |ui| {
            self.toolbar(ui);
        });

        egui::Panel::bottom("status_footer").show(ui, |ui| {
            self.status_footer(ui);
        });

        // Budget the side-panel widths so the central pane keeps a usable
        // minimum width: left panels share whatever remains after the central
        // minimum and any right-side panel, capped per panel. Without this,
        // several open panels can consume the whole window and crush the
        // conversation/input area into a sliver that clips its controls.
        let visible_left = [
            panels::Panel::Sessions,
            panels::Panel::Workspace,
            panels::Panel::Skills,
            panels::Panel::Automations,
            panels::Panel::Scratchpad,
        ]
        .iter()
        .filter(|p| self.panel_visibility.is_visible(**p))
        .count();
        let reserved_right = if self.show_agent_events {
            AGENT_TIMELINE_DEFAULT_WIDTH
        } else {
            0.0
        };
        let left_budget = (ui.available_width() - MIN_CENTRAL_WIDTH - reserved_right).max(0.0);
        let per_panel_max = if visible_left > 0 {
            (left_budget / visible_left as f32).min(SIDE_PANEL_MAX_WIDTH)
        } else {
            SIDE_PANEL_MAX_WIDTH
        };

        if self.panel_visibility.is_visible(panels::Panel::Sessions) {
            egui::Panel::left("sessions_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.sessions_panel(ui);
                });
        }

        if self.panel_visibility.is_visible(panels::Panel::Workspace) {
            egui::Panel::left("workspace_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.workspace_panel(ui);
                });
        }

        if self.panel_visibility.is_visible(panels::Panel::Skills) {
            egui::Panel::left("skills_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.skills_panel(ui);
                });
        }

        if self.panel_visibility.is_visible(panels::Panel::Automations) {
            egui::Panel::left("automations_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.automations_panel(ui);
                });
        }

        if self.panel_visibility.is_visible(panels::Panel::Scratchpad) {
            egui::Panel::left("scratchpad_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.scratchpad_panel(ui);
                });
        }

        if self.show_agent_events {
            egui::Panel::right("agent_timeline_panel")
                .default_size(AGENT_TIMELINE_DEFAULT_WIDTH)
                .show(ui, |ui| {
                    self.agent_events_inspector(ui);
                });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            // A file open in the editor replaces the conversation pane so it
            // gets the full central height above the input; the message list
            // and run controls come back when it is closed.
            if self.open_file.is_none() {
                self.conversation_search_bar(ui);
                self.message_list(ui);
                self.agent_run_control(ui);
                self.running_tools_view(ui);
                self.pending_sends_view(ui);
            }
            self.file_editor(ui);
            self.input_area(ui);
            self.send_later_form(ui);
        });
    }
}
