//! Staged file edits awaiting user approval (Phase 66.3).
//!
//! The agent's `write_file` tool stages content here instead of writing to
//! disk; a Pending Changes panel applies or reverts each entry. Reads overlay
//! staged content so an agent sees its own unapplied edits during a run.

use std::{collections::BTreeMap, path::Path, sync::Mutex};

/// A single staged file edit.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingEdit {
    /// Workspace-relative display path (also the store key).
    pub path:             String,
    /// Content staged by the agent.
    pub staged_content:   String,
    /// On-disk content at stage time (`None` = the file did not exist).
    pub original_content: Option<String>,
}

/// Thread-safe store of staged edits, keyed by workspace-relative path. A
/// `BTreeMap` keeps iteration deterministic (path-sorted) for the UI and
/// tests.
#[derive(Debug, Default)]
pub struct PendingEdits {
    inner: Mutex<BTreeMap<String, PendingEdit>>,
}

impl PendingEdits {
    pub fn new() -> Self { Self::default() }

    /// Stage `content` for `path`, capturing the on-disk baseline on first
    /// stage so a later revert can restore it. A re-stage overwrites the
    /// staged content but keeps the original baseline.
    pub fn stage(&self, path: &str, content: &str, workspace_root: &Path) {
        let mut map = self.inner.lock().unwrap();
        if let Some(entry) = map.get_mut(path) {
            entry.staged_content = content.to_string();
        } else {
            let full = workspace_root.join(path);
            let original_content = std::fs::read_to_string(&full).ok();
            map.insert(
                path.to_string(),
                PendingEdit {
                    path: path.to_string(),
                    staged_content: content.to_string(),
                    original_content,
                },
            );
        }
    }

    /// The staged content for `path`, if any. Used by the read overlay.
    pub fn staged(&self, path: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .get(path)
            .map(|entry| entry.staged_content.clone())
    }

    /// Snapshot of all staged edits in deterministic (path-sorted) order.
    pub fn list(&self) -> Vec<PendingEdit> {
        self.inner.lock().unwrap().values().cloned().collect()
    }

    pub fn is_empty(&self) -> bool { self.inner.lock().unwrap().is_empty() }

    pub fn len(&self) -> usize { self.inner.lock().unwrap().len() }

    /// Write the staged content to disk and drop the entry, creating parent
    /// directories as needed. A failed write keeps the edit staged.
    pub fn apply(&self, path: &str, workspace_root: &Path) -> Result<(), String> {
        let entry = self
            .inner
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or_else(|| format!("no pending edit for '{path}'"))?;
        let full = workspace_root.join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create parent directories: {e}"))?;
        }
        std::fs::write(&full, &entry.staged_content)
            .map_err(|e| format!("failed to write '{}': {e}", path))?;
        self.inner.lock().unwrap().remove(path);
        Ok(())
    }

    /// Drop the staged entry without touching disk. Returns whether an entry
    /// was present.
    pub fn revert(&self, path: &str) -> bool { self.inner.lock().unwrap().remove(path).is_some() }

    /// Drop every staged edit without touching disk.
    pub fn clear(&self) { self.inner.lock().unwrap().clear(); }
}

#[cfg(test)]
mod tests {
    use {super::*, tempfile::TempDir};

    #[test]
    fn stage_captures_existing_file_baseline() {
        let tmp = TempDir::new().unwrap();
        let path = "src/main.rs";
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join(path), "old").unwrap();
        let pending = PendingEdits::new();
        pending.stage(path, "new", tmp.path());
        assert_eq!(pending.len(), 1);
        let entry = pending.list().remove(0);
        assert_eq!(entry.path, path);
        assert_eq!(entry.staged_content, "new");
        assert_eq!(entry.original_content.as_deref(), Some("old"));
    }

    #[test]
    fn stage_new_file_has_no_baseline() {
        let tmp = TempDir::new().unwrap();
        let pending = PendingEdits::new();
        pending.stage("new.txt", "hello", tmp.path());
        let entry = pending.list().remove(0);
        assert_eq!(entry.original_content, None);
    }

    #[test]
    fn restage_overwrites_content_keeps_baseline() {
        let tmp = TempDir::new().unwrap();
        let path = "a.txt";
        std::fs::write(tmp.path().join(path), "old").unwrap();
        let pending = PendingEdits::new();
        pending.stage(path, "v1", tmp.path());
        pending.stage(path, "v2", tmp.path());
        assert_eq!(pending.len(), 1);
        let entry = pending.list().remove(0);
        assert_eq!(entry.staged_content, "v2");
        assert_eq!(entry.original_content.as_deref(), Some("old"));
    }

    #[test]
    fn list_is_path_sorted() {
        let tmp = TempDir::new().unwrap();
        let pending = PendingEdits::new();
        pending.stage("b.rs", "1", tmp.path());
        pending.stage("a.rs", "2", tmp.path());
        pending.stage("c.rs", "3", tmp.path());
        let entries = pending.list();
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["a.rs", "b.rs", "c.rs"]);
    }

    #[test]
    fn staged_overlay_returns_content() {
        let tmp = TempDir::new().unwrap();
        let pending = PendingEdits::new();
        assert_eq!(pending.staged("x.txt"), None);
        pending.stage("x.txt", "hello", tmp.path());
        assert_eq!(pending.staged("x.txt").as_deref(), Some("hello"));
    }

    #[test]
    fn apply_writes_and_clears_entry() {
        let tmp = TempDir::new().unwrap();
        let path = "deep/nested/file.rs";
        let pending = PendingEdits::new();
        pending.stage(path, "fn main() {}", tmp.path());
        pending.apply(path, tmp.path()).unwrap();
        // Created parent dirs and wrote content.
        assert_eq!(
            std::fs::read_to_string(tmp.path().join(path)).unwrap(),
            "fn main() {}"
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn apply_unknown_path_errors() {
        let tmp = TempDir::new().unwrap();
        let pending = PendingEdits::new();
        assert!(pending.apply("missing.txt", tmp.path()).is_err());
    }

    #[test]
    fn revert_drops_entry_without_writing() {
        let tmp = TempDir::new().unwrap();
        let path = "a.txt";
        let pending = PendingEdits::new();
        pending.stage(path, "new", tmp.path());
        assert!(pending.revert(path));
        assert!(!pending.revert(path));
        assert!(pending.is_empty());
        assert!(!tmp.path().join(path).exists());
    }

    #[test]
    fn clear_drops_all_entries() {
        let tmp = TempDir::new().unwrap();
        let pending = PendingEdits::new();
        pending.stage("a", "1", tmp.path());
        pending.stage("b", "2", tmp.path());
        pending.clear();
        assert!(pending.is_empty());
    }
}
