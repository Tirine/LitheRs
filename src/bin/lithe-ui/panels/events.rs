use crate::*;

impl LitheApp {
    pub(crate) fn agent_events_inspector(&mut self, ui: &mut egui::Ui) {
        // Agent events inspector: a condensed summary once a run has finished,
        // the live event rows otherwise, with the raw log behind a toggle.
        let id = ui.make_persistent_id("agent_events_inspector");
        let state =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
        let header_resp = state.show_header(ui, |ui| {
            ui.heading("Agent events");
        });
        header_resp.body(|ui| {
            ui.checkbox(&mut self.timeline.raw, "Raw log");
            ui.separator();
            if self.timeline.raw {
                self.render_agent_events_raw(ui);
            } else if self.timeline.events.is_empty() {
                ui.weak("no events yet");
            } else {
                self.render_agent_events_timeline(ui);
            }
        });
        ui.separator();
    }

    /// Raw one-line-per-event dump, kept for debugging. Rendered via
    /// [`Self::render_text_with_references`] so file paths stay clickable.
    pub(crate) fn render_agent_events_raw(&mut self, ui: &mut egui::Ui) {
        let mut open_requested = Vec::new();
        for event in self.timeline.events.iter() {
            let mut request = None;
            self.render_text_with_references(ui, &event.raw_line(), &mut request);
            if let Some(r) = request {
                open_requested.push(r);
            }
        }
        for r in open_requested {
            self.open_file_at(&r);
        }
    }

    /// Timeline view: after a run, a condensed summary with an expandable
    /// detail list; while a run is in progress, the live event rows.
    pub(crate) fn render_agent_events_timeline(&mut self, ui: &mut egui::Ui) {
        let summary = summarize_turn(self.timeline.events.iter());
        if summary.outcome.is_some() {
            ui.colored_label(egui::Color32::GRAY, summary_line(&summary));
            let label = if self.timeline.details {
                "Hide details"
            } else {
                "Show details"
            };
            if ui.button(label).clicked() {
                self.timeline.details = !self.timeline.details;
            }
            if self.timeline.details {
                self.render_agent_event_rows(ui);
            }
        } else {
            self.render_agent_event_rows(ui);
        }
    }

    pub(crate) fn render_agent_event_rows(&mut self, ui: &mut egui::Ui) {
        // Rows are rendered from a snapshot cache recomputed only when events
        // are appended (M12). The cache may be empty when events were pushed
        // directly (tests), so it is built lazily on the first render.
        if self.timeline.event_rows_cache.is_none() {
            let rows: Vec<(&'static str, egui::Color32, String)> = self
                .timeline
                .events
                .iter()
                .map(|event| {
                    let (kind, detail) = event.timeline_row();
                    let badge = tool_kind_badge(kind);
                    (
                        badge.label,
                        badge.color,
                        truncate_chars(&detail, TIMELINE_RESULT_SNIPPET_LEN).into_owned(),
                    )
                })
                .collect();
            self.timeline.event_rows_cache = Some(Arc::new(rows));
        }
        let rows = self.timeline.event_rows_cache.clone().unwrap();
        for (label, color, detail) in rows.iter() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(*color, *label);
                ui.label(detail);
            });
        }
    }
}
