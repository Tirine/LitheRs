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
}

/// Which side panels are currently visible. All start visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelVisibility {
    pub sessions:  bool,
    pub workspace: bool,
    pub skills:    bool,
}

impl Default for PanelVisibility {
    fn default() -> Self {
        Self {
            sessions:  true,
            workspace: true,
            skills:    true,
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
        }
    }

    /// Flip the visibility of `panel`.
    pub fn toggle(&mut self, panel: Panel) {
        match panel {
            Panel::Sessions => self.sessions = !self.sessions,
            Panel::Workspace => self.workspace = !self.workspace,
            Panel::Skills => self.skills = !self.skills,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Panel, PanelVisibility};

    #[test]
    fn all_panels_start_visible() {
        let v = PanelVisibility::default();
        assert!(v.is_visible(Panel::Sessions));
        assert!(v.is_visible(Panel::Workspace));
        assert!(v.is_visible(Panel::Skills));
    }

    #[test]
    fn toggle_hides_and_restores_each_panel() {
        for panel in [Panel::Sessions, Panel::Workspace, Panel::Skills] {
            let mut v = PanelVisibility::default();
            v.toggle(panel);
            assert!(!v.is_visible(panel));
            v.toggle(panel);
            assert!(v.is_visible(panel));
        }
    }

    #[test]
    fn toggling_one_panel_does_not_affect_others() {
        let mut v = PanelVisibility::default();
        v.toggle(Panel::Workspace);
        assert!(!v.is_visible(Panel::Workspace));
        assert!(v.is_visible(Panel::Sessions));
        assert!(v.is_visible(Panel::Skills));
    }
}
