//! Persistence for small UI state values (currently just the Chat/Agent
//! mode) across app restarts. egui-free so it is unit-testable without a UI.
//!
//! Stored as a tiny JSON file next to the session store. Missing or invalid
//! files fall back to defaults (the caller decides what the default is).

use std::path::Path;

/// File name of the UI-state file inside the session directory.
pub const UI_STATE_FILE: &str = "ui_state.json";

/// Full path of the UI-state file inside `session_dir`.
pub fn ui_state_path(session_dir: &Path) -> std::path::PathBuf { session_dir.join(UI_STATE_FILE) }

/// Write the active mode ("chat" | "agent") to `path`.
pub fn save_mode(path: &Path, mode: &str) -> std::io::Result<()> {
    let state = serde_json::json!({"mode": mode});
    std::fs::write(path, serde_json::to_vec(&state)?)
}

/// Read the persisted mode from `path`. Returns `None` when the file is
/// missing, unreadable, or does not contain a string `mode` field.
pub fn load_mode(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get("mode")
        .and_then(|m| m.as_str())
        .map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use {
        super::{load_mode, save_mode},
        std::path::Path,
    };

    #[test]
    fn save_then_load_round_trips_both_modes() {
        let dir = std::env::temp_dir().join("lithe-ui-state-1");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui_state.json");
        save_mode(&path, "agent").unwrap();
        assert_eq!(load_mode(&path).as_deref(), Some("agent"));
        save_mode(&path, "chat").unwrap();
        assert_eq!(load_mode(&path).as_deref(), Some("chat"));
    }

    #[test]
    fn missing_file_falls_back_to_default() {
        let dir = std::env::temp_dir().join("lithe-ui-state-2");
        let path = dir.join("ui_state.json");
        assert_eq!(load_mode(&path), None);
    }

    #[test]
    fn corrupt_file_falls_back_to_default() {
        let dir = std::env::temp_dir().join("lithe-ui-state-3");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui_state.json");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load_mode(&path), None);
    }

    #[test]
    fn missing_mode_field_falls_back_to_default() {
        let dir = std::env::temp_dir().join("lithe-ui-state-4");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui_state.json");
        std::fs::write(&path, r#"{"other":1}"#).unwrap();
        assert_eq!(load_mode(&path), None);
    }

    #[test]
    fn non_string_mode_falls_back_to_default() {
        let dir = std::env::temp_dir().join("lithe-ui-state-5");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui_state.json");
        std::fs::write(&path, r#"{"mode":42}"#).unwrap();
        assert_eq!(load_mode(&path), None);
    }

    #[test]
    fn path_helper_resolves_inside_session_dir() {
        let session_dir = Path::new(".lithe_sessions");
        assert_eq!(
            super::ui_state_path(session_dir),
            session_dir.join("ui_state.json")
        );
    }
}
