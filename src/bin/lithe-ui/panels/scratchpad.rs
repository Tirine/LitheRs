use crate::*;

impl LitheApp {
    /// Left side panel for the per-session scratchpad notes (69.3).
    pub(crate) fn scratchpad_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Scratchpad");
        ui.separator();
        if ui
            .checkbox(&mut self.include_scratchpad_in_context, "Feed to agent")
            .on_hover_text("Include these notes as system context in agent runs")
            .changed()
        {
            self.persist_ui_state();
        }
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            let resp = ui.add(
                egui::TextEdit::multiline(&mut self.scratchpad)
                    .desired_width(f32::INFINITY)
                    .desired_rows(10)
                    .hint_text("Plans / notes…"),
            );
            if resp.changed() {
                self.scratchpad_dirty = true;
            }
        });
    }
}
