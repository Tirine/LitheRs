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
            ui.checkbox(&mut self.agent_timeline_raw, "Raw log");
            ui.separator();
            if self.agent_timeline_raw {
                self.render_agent_events_raw(ui);
            } else if self.agent_events.is_empty() {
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
        let lines: Vec<String> = self
            .agent_events
            .iter()
            .map(|ev| {
                match ev {
                    AgentEvent::ToolCallStarted {
                        name, arguments, ..
                    } => {
                        format!("tool {name} start: {arguments}")
                    },
                    AgentEvent::ToolCallFinished { name, result, .. } => {
                        format!("tool {name} finish: {result}")
                    },
                    AgentEvent::AgentFinished { content } => {
                        format!("agent finished: {content}")
                    },
                    AgentEvent::AgentCapReached { iterations } => {
                        format!("iteration cap reached: {iterations}")
                    },
                    AgentEvent::AgentError { message } => {
                        format!("agent error: {message}")
                    },
                }
            })
            .collect();
        for line in lines {
            let mut open_requested = None;
            self.render_text_with_references(ui, &line, &mut open_requested);
            if let Some(r) = open_requested {
                self.open_file_at(&r);
            }
        }
    }

    /// Timeline view: after a run, a condensed summary with an expandable
    /// detail list; while a run is in progress, the live event rows.
    pub(crate) fn render_agent_events_timeline(&mut self, ui: &mut egui::Ui) {
        let summary = summarize_turn(self.agent_events.iter());
        if summary.outcome.is_some() {
            ui.colored_label(egui::Color32::GRAY, summary_line(&summary));
            let label = if self.agent_timeline_details {
                "Hide details"
            } else {
                "Show details"
            };
            if ui.button(label).clicked() {
                self.agent_timeline_details = !self.agent_timeline_details;
            }
            if self.agent_timeline_details {
                self.render_agent_event_rows(ui);
            }
        } else {
            self.render_agent_event_rows(ui);
        }
    }

    pub(crate) fn render_agent_event_rows(&self, ui: &mut egui::Ui) {
        for event in &self.agent_events {
            let (badge, color, detail) = self.agent_event_row(event);
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(color, badge);
                ui.label(detail);
            });
        }
    }

    /// One timeline row: a colored kind badge plus a short detail line.
    pub(crate) fn agent_event_row(
        &self,
        event: &AgentEvent,
    ) -> (&'static str, egui::Color32, String) {
        match event {
            AgentEvent::ToolCallStarted {
                name, arguments, ..
            } => {
                let (badge, color) = tool_badge(name);
                (badge, color, format!("{name} <- {arguments}"))
            },
            AgentEvent::ToolCallFinished { name, result, .. } => {
                let (badge, color) = tool_badge(name);
                (
                    badge,
                    color,
                    format!(
                        "{name} -> {}",
                        truncate_chars(result, TIMELINE_RESULT_SNIPPET_LEN)
                    ),
                )
            },
            AgentEvent::AgentFinished { content } => ("FIN", egui::Color32::GREEN, content.clone()),
            AgentEvent::AgentCapReached { iterations } => {
                (
                    "CAP",
                    egui::Color32::GOLD,
                    format!("iteration cap reached after {iterations} turns"),
                )
            },
            AgentEvent::AgentError { message } => ("ERR", egui::Color32::RED, message.clone()),
        }
    }
}
