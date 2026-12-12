use {crate::*, lithe_rs::proxy::panels};

/// Left side panels in fixed display order, with their egui panel ids (M17).
const LEFT_PANELS: [(panels::Panel, &str); 6] = [
    (panels::Panel::Sessions, "sessions_panel"),
    (panels::Panel::Workspace, "workspace_panel"),
    (panels::Panel::Skills, "skills_panel"),
    (panels::Panel::Automations, "automations_panel"),
    (panels::Panel::Scratchpad, "scratchpad_panel"),
    (panels::Panel::Board, "board_panel"),
];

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
        // default width: left panels share whatever remains after the central
        // minimum and any right-side panel, capped per panel (M17). The *max*
        // size is far more generous: a panel can be dragged until every other
        // window (central pane, sibling panels, timeline) is down to its tiny
        // `MIN_PANEL_SIZE` floor (user request 2026-11-22).
        let visible_left = [
            panels::Panel::Sessions,
            panels::Panel::Workspace,
            panels::Panel::Skills,
            panels::Panel::Automations,
            panels::Panel::Scratchpad,
            panels::Panel::Board,
        ]
        .iter()
        .filter(|p| self.panel_visibility.is_visible(**p))
        .count();
        let visible_total = visible_left + usize::from(self.timeline.show);
        let reserved_right = if self.timeline.show {
            AGENT_TIMELINE_DEFAULT_WIDTH
        } else {
            0.0
        };
        let left_budget = (ui.available_width() - MIN_CENTRAL_WIDTH - reserved_right).max(0.0);
        let per_panel_default = if visible_left > 0 {
            (left_budget / visible_left as f32).min(SIDE_PANEL_MAX_WIDTH)
        } else {
            SIDE_PANEL_MAX_WIDTH
        };
        let available = ui.available_width();
        let per_panel_max = panel_max_width(available, visible_total + 1);
        let timeline_max = panel_max_width(available, visible_left + 1);

        for (panel, id) in LEFT_PANELS {
            if !self.panel_visibility.is_visible(panel) {
                continue;
            }
            egui::Panel::left(id)
                .default_size(per_panel_default.min(DEFAULT_SIDE_PANEL_WIDTH))
                .min_size(MIN_PANEL_SIZE)
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    match panel {
                        panels::Panel::Sessions => self.sessions_panel(ui),
                        panels::Panel::Workspace => self.workspace_panel(ui),
                        panels::Panel::Skills => self.skills_panel(ui),
                        panels::Panel::Automations => self.automations_panel(ui),
                        panels::Panel::Scratchpad => self.scratchpad_panel(ui),
                        panels::Panel::Board => self.board_panel(ui),
                    }
                });
        }

        if self.timeline.show {
            egui::Panel::right("agent_timeline_panel")
                .default_size(AGENT_TIMELINE_DEFAULT_WIDTH)
                .min_size(MIN_PANEL_SIZE)
                .max_size(timeline_max)
                .show(ui, |ui| {
                    self.agent_events_inspector(ui);
                });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            // A file open in the editor replaces the conversation pane so it
            // gets the full central height above the input; the message list
            // and run controls come back when it is closed.
            if self.editor.open_file.is_none() {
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

        if self.agent_config_open {
            self.agent_config_window(ui.ctx());
        }
        self.session_tools_window(ui.ctx());
    }
}
