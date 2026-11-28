use crate::*;

#[derive(Default)]
pub(crate) struct BoardPanelState {
    pub(crate) scope:      BoardScope,
    pub(crate) input_text: String,
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub(crate) enum BoardScope {
    #[default]
    Workspace,
    Global,
}

impl LitheApp {
    pub(crate) fn board_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Communication Boards");
        ui.separator();

        ui.horizontal(|ui| {
            if ui
                .selectable_label(self.board_state.scope == BoardScope::Workspace, "Workspace")
                .clicked()
            {
                self.board_state.scope = BoardScope::Workspace;
            }
            if ui
                .selectable_label(self.board_state.scope == BoardScope::Global, "Global")
                .clicked()
            {
                self.board_state.scope = BoardScope::Global;
            }
        });
        ui.separator();

        let store = lithe_rs::persist::BoardStore::new(self.workspace.root.clone());
        let messages = match self.board_state.scope {
            BoardScope::Workspace => store.read_workspace_messages().unwrap_or_default(),
            BoardScope::Global => store.read_global_messages().unwrap_or_default(),
        };

        let height = ui.available_height() - 80.0;
        egui::ScrollArea::vertical()
            .max_height(height)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if messages.is_empty() {
                    ui.label("(No messages yet)");
                } else {
                    for m in &messages {
                        ui.horizontal(|ui| {
                            ui.strong(&m.sender);
                            ui.small(format!("[{}]", m.id));
                            for target in &m.target_agents {
                                ui.small(format!("-> {target}"));
                            }
                        });
                        ui.label(&m.text);
                        ui.separator();
                    }
                }
            });

        ui.separator();
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.board_state.input_text)
                    .hint_text("Post a message...")
                    .desired_width(ui.available_width() - 60.0),
            );
            let send = ui.button("Post").clicked()
                || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            if send && !self.board_state.input_text.trim().is_empty() {
                let text = std::mem::take(&mut self.board_state.input_text);
                let id = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as u64;
                let timestamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() as i64;
                let msg = lithe_rs::persist::BoardMessage {
                    id,
                    sender: "user".to_string(),
                    timestamp,
                    text,
                    target_agents: Vec::new(),
                    expect_reply: None,
                    reply_to: None,
                };
                let _ = match self.board_state.scope {
                    BoardScope::Workspace => store.append_workspace_message(msg),
                    BoardScope::Global => store.append_global_message(msg),
                };
            }
        });
    }
}
