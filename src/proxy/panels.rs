//! Session-scoped visibility state for the UI's left side panels.
//!
//! egui-free so the toggle logic is unit-testable without a UI. The app
//! persists this struct for its whole session (it is a plain field on the app
//! struct), which is all 51.7.2 requires.

/// The left-side panels that can be collapsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Sessions,
    Workspace,
    Skills,
    Automations,
    Scratchpad,
    Board,
}

/// Which side panels are currently visible. Only the workspace starts open;
/// the rest are opt-in from the toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelVisibility {
    pub sessions:    bool,
    pub workspace:   bool,
    pub skills:      bool,
    pub automations: bool,
    pub scratchpad:  bool,
    pub board:       bool,
}

impl Default for PanelVisibility {
    fn default() -> Self {
        Self {
            sessions:    false,
            workspace:   true,
            skills:      false,
            automations: false,
            scratchpad:  false,
            board:       false,
        }
    }
}

impl PanelVisibility {
    /// Whether `panel` is currently shown.
    pub fn is_visible(&self, panel: Panel) -> bool {
        match panel {
            Panel::Sessions => self.sessions,
            Panel::Workspace => self.workspace,
            Panel::Skills => self.skills,
            Panel::Automations => self.automations,
            Panel::Scratchpad => self.scratchpad,
            Panel::Board => self.board,
        }
    }

    /// Flip the visibility of `panel`.
    pub fn toggle(&mut self, panel: Panel) {
        match panel {
            Panel::Sessions => self.sessions = !self.sessions,
            Panel::Workspace => self.workspace = !self.workspace,
            Panel::Skills => self.skills = !self.skills,
            Panel::Automations => self.automations = !self.automations,
            Panel::Scratchpad => self.scratchpad = !self.scratchpad,
            Panel::Board => self.board = !self.board,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Panel, PanelVisibility};

    #[test]
    fn only_workspace_panel_starts_visible() {
        let v = PanelVisibility::default();
        assert!(v.is_visible(Panel::Workspace));
        assert!(!v.is_visible(Panel::Sessions));
        assert!(!v.is_visible(Panel::Skills));
        assert!(!v.is_visible(Panel::Automations));
        assert!(!v.is_visible(Panel::Scratchpad));
    }

    #[test]
    fn toggle_hides_and_restores_each_panel() {
        for panel in [
            Panel::Sessions,
            Panel::Workspace,
            Panel::Skills,
            Panel::Automations,
            Panel::Scratchpad,
        ] {
            let mut v = PanelVisibility {
                sessions:    true,
                workspace:   true,
                skills:      true,
                automations: true,
                scratchpad:  true,
                board:       false,
            };
            v.toggle(panel);
            assert!(!v.is_visible(panel));
            v.toggle(panel);
            assert!(v.is_visible(panel));
        }
    }

    #[test]
    fn toggling_one_panel_does_not_affect_others() {
        let mut v = PanelVisibility {
            sessions:    true,
            workspace:   true,
            skills:      true,
            automations: true,
            scratchpad:  true,
            board:       false,
        };
        v.toggle(Panel::Workspace);
        assert!(!v.is_visible(Panel::Workspace));
        assert!(v.is_visible(Panel::Sessions));
        assert!(v.is_visible(Panel::Skills));
    }
}
