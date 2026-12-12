//! Multi-session store replacing the single flat history file.
//!
//! Sessions are stored as one JSON file each under a store directory. The
//! store lists session *metadata* without loading full histories, so lists can
//! stay light. This module is egui-free and UI-agnostic.

use {
    serde::{Deserialize, Serialize},
    std::{
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    },
};

const SESSION_SUFFIX: &str = ".json";

/// Session metadata: light, cheap to list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionMeta {
    pub id:      String,
    pub title:   String,
    pub created: u64,
    /// MRU ordering index: strictly increasing on every write; not a
    /// wall-clock timestamp. The session list sorts by this descending.
    pub updated: u64,
}

/// A message in a conversation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionMessage {
    pub role:       String,
    pub content:    String,
    /// Optional reasoning/thinking text, rendered separately from content.
    #[serde(default)]
    pub reasoning:  Option<String>,
    #[serde(default)]
    pub tool_calls: Option<Vec<serde_json::Value>>,
}

/// Full session content (history + scratchpad; metadata is stored separately).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionData {
    pub messages:   Vec<SessionMessage>,
    /// Free-form agent scratchpad notes for this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratchpad: Option<String>,
    /// Per-session UI settings snapshot; `None` when the session was never
    /// customized (global UI-state defaults apply).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings:   Option<SessionSettings>,
}

/// A session's own configuration snapshot: mode, model, reasoning effort,
/// selected agent, active skills, and scratchpad-in-context. `None` fields
/// mean "not stored; use the global default". Stored inside `SessionData` so
/// session listing stays light (the meta file is untouched).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct SessionSettings {
    /// "chat" | "agent".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode:                          Option<String>,
    /// Model id selected in the toolbar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model:                         Option<String>,
    /// Per-run reasoning effort (`none`/`minimal`/`low`/`medium`/`high`/
    /// `xhigh`); `None` = off (let the proxy's config apply).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort:              Option<String>,
    /// Id of the agent profile selected for agent-mode runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_agent:                Option<String>,
    /// Skill names active in this session (known names only at apply time).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_skills:                 Vec<String>,
    /// Whether the session's scratchpad is fed to the agent as context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_scratchpad_in_context: Option<bool>,
    /// Tool names allowed in this session; `None` = all registered tools.
    /// Session restrictions act as a deny list over the full registry and are
    /// combined with any per-agent profile (`None` = all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools:                         Option<Vec<String>>,
}

/// The on-disk store.
pub struct SessionStore {
    dir: PathBuf,
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The next strictly-monotonic MRU index: one past the newest existing
/// value. `metas` must be sorted by `updated` descending (as `list()`
/// returns), so the newest value is simply the first element. Every write
/// (save, rename, touch, create) gets a unique, increasing index, so the
/// list's recency ordering is deterministic even for rapid same-millisecond
/// activity.
fn next_updated(metas: &[SessionMeta]) -> u64 { metas.first().map_or(0, |m| m.updated) + 1 }

impl SessionStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let _ = std::fs::create_dir_all(&dir);
        Self { dir }
    }

    fn meta_path(&self, id: &str) -> PathBuf { self.dir.join(format!("{id}.meta.json")) }

    fn data_path(&self, id: &str) -> PathBuf { self.dir.join(format!("{id}{SESSION_SUFFIX}")) }

    /// List session metadata, sorted by most recently updated.
    pub fn list(&self) -> Vec<SessionMeta> {
        let mut metas = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Some(_id) = name.strip_suffix(".meta.json") else {
                    continue;
                };
                if let Ok(text) = std::fs::read_to_string(&path)
                    && let Ok(meta) = serde_json::from_str::<SessionMeta>(&text)
                {
                    metas.push(meta);
                }
            }
        }
        metas.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| b.id.cmp(&a.id)));
        metas
    }

    /// Create a session; returns its id. If `title` is empty, the title is
    /// initialized to "Untitled".
    pub fn create(&self, title: &str) -> String {
        let id = format!("s-{}-{}", now_millis(), self.next_seq());
        let metas = self.list();
        let meta = SessionMeta {
            id:      id.clone(),
            title:   if title.is_empty() {
                "Untitled".to_string()
            } else {
                title.to_string()
            },
            created: now_millis(),
            updated: next_updated(&metas),
        };
        let _ = std::fs::write(
            self.meta_path(&id),
            serde_json::to_string_pretty(&meta).unwrap(),
        );
        let _ = std::fs::write(
            self.data_path(&id),
            serde_json::to_string_pretty(&SessionData::default()).unwrap(),
        );
        id
    }

    /// In-memory monotonic counter combined with the process id to reduce
    /// session-id collisions within and across processes.
    fn next_seq(&self) -> u64 {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let pid = std::process::id() as u64;
        (n << 20) | (pid & 0xFFFFF)
    }

    /// Read a session's full data (None if absent or corrupt).
    fn read_data(&self, id: &str) -> Option<SessionData> {
        std::fs::read_to_string(self.data_path(id))
            .ok()
            .and_then(|t| serde_json::from_str::<SessionData>(&t).ok())
    }

    /// Persist session data and bump the updated timestamp.
    fn write_data(&self, id: &str, data: &SessionData) {
        let _ = std::fs::write(
            self.data_path(id),
            serde_json::to_string_pretty(data).unwrap(),
        );
        let metas = self.list();
        let mut meta = metas
            .iter()
            .find(|m| m.id == id)
            .cloned()
            .unwrap_or_else(|| {
                SessionMeta {
                    id:      id.to_string(),
                    title:   "Untitled".to_string(),
                    created: now_millis(),
                    updated: next_updated(&metas),
                }
            });
        meta.updated = next_updated(&metas);
        let _ = std::fs::write(
            self.meta_path(id),
            serde_json::to_string_pretty(&meta).unwrap(),
        );
    }

    /// Load a session's messages (empty if absent).
    pub fn load(&self, id: &str) -> Vec<SessionMessage> {
        self.read_data(id).map(|d| d.messages).unwrap_or_default()
    }

    /// Replace a session's messages, preserving its scratchpad, and bump the
    /// updated timestamp.
    pub fn save(&self, id: &str, messages: &[SessionMessage]) {
        let mut data = self.read_data(id).unwrap_or_default();
        data.messages = messages.to_vec();
        self.write_data(id, &data);
    }

    /// Load a session's scratchpad notes (empty if absent).
    pub fn load_scratchpad(&self, id: &str) -> String {
        self.read_data(id)
            .and_then(|d| d.scratchpad)
            .unwrap_or_default()
    }

    /// Replace a session's scratchpad notes and bump the updated timestamp.
    pub fn save_scratchpad(&self, id: &str, text: &str) {
        let mut data = self.read_data(id).unwrap_or_default();
        data.scratchpad = Some(text.to_string());
        self.write_data(id, &data);
    }

    /// Load a session's settings snapshot (`None` if absent or not stored).
    pub fn load_settings(&self, id: &str) -> Option<SessionSettings> {
        self.read_data(id).and_then(|d| d.settings)
    }

    /// Store a session's settings snapshot, preserving its messages and
    /// scratchpad, and bump the updated timestamp.
    pub fn save_settings(&self, id: &str, settings: &SessionSettings) -> std::io::Result<()> {
        let mut data = self.read_data(id).unwrap_or_default();
        data.settings = Some(settings.clone());
        self.write_data(id, &data);
        Ok(())
    }

    /// Rename a session; returns false if the session doesn't exist.
    pub fn rename(&self, id: &str, new_title: &str) -> bool {
        let metas = self.list();
        let Some(mut meta) = metas.iter().find(|m| m.id == id).cloned() else {
            return false;
        };
        meta.title = new_title.to_string();
        meta.updated = next_updated(&metas);
        let _ = std::fs::write(
            self.meta_path(id),
            serde_json::to_string_pretty(&meta).unwrap(),
        );
        true
    }

    /// Bump a session's `updated` timestamp so the list reorders to
    /// most-recently-used first (e.g. when the user switches to it).
    pub fn touch(&self, id: &str) {
        let metas = self.list();
        let Some(mut meta) = metas.iter().find(|m| m.id == id).cloned() else {
            return;
        };
        meta.updated = next_updated(&metas);
        let _ = std::fs::write(
            self.meta_path(id),
            serde_json::to_string_pretty(&meta).unwrap(),
        );
    }

    /// Delete a session; returns true if either file was removed.
    pub fn delete(&self, id: &str) -> bool {
        let mut removed = false;
        for p in [self.meta_path(id), self.data_path(id)] {
            if p.exists() {
                let _ = std::fs::remove_file(p);
                removed = true;
            }
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (SessionStore, tempfile::TempDir) {
        let tmp = tempfile::TempDir::new().unwrap();
        (SessionStore::new(tmp.path()), tmp)
    }

    #[test]
    fn create_list_load_save_roundtrip() {
        let (store, _tmp) = store();
        let id = store.create("hello");
        let metas = store.list();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].title, "hello");
        assert!(store.load(&id).is_empty());

        store.save(
            &id,
            &[
                SessionMessage {
                    role:       "user".into(),
                    content:    "hi".into(),
                    reasoning:  None,
                    tool_calls: None,
                },
                SessionMessage {
                    role:       "assistant".into(),
                    content:    "hello!".into(),
                    reasoning:  None,
                    tool_calls: None,
                },
            ],
        );
        let msgs = store.load(&id);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1].content, "hello!");
    }

    #[test]
    fn rename_and_delete() {
        let (store, _tmp) = store();
        let id = store.create("old");
        assert!(store.rename(&id, "new"));
        let metas = store.list();
        assert_eq!(metas[0].title, "new");

        assert!(store.delete(&id));
        assert!(store.list().is_empty());
        assert!(!store.delete(&id), "second delete reports false");
    }

    #[test]
    fn scratchpad_roundtrip_and_independent_of_messages() {
        let (store, _tmp) = store();
        let id = store.create("notes");
        assert_eq!(store.load_scratchpad(&id), "");

        store.save_scratchpad(&id, "plan: fix the bug");
        assert_eq!(store.load_scratchpad(&id), "plan: fix the bug");

        // Saving messages must not clobber the scratchpad.
        store.save(
            &id,
            &[SessionMessage {
                role:       "user".into(),
                content:    "go".into(),
                reasoning:  None,
                tool_calls: None,
            }],
        );
        assert_eq!(store.load_scratchpad(&id), "plan: fix the bug");
        assert_eq!(store.load(&id).len(), 1);
    }

    #[test]
    fn scratchpad_absent_id_falls_back_to_empty() {
        let (store, _tmp) = store();
        assert_eq!(store.load_scratchpad("s-missing"), "");
    }

    #[test]
    fn save_scratchpad_bumps_updated() {
        let (store, _tmp) = store();
        let id = store.create("a");
        let before = store.list()[0].updated;
        std::thread::sleep(std::time::Duration::from_millis(2));
        store.save_scratchpad(&id, "x");
        assert!(store.list()[0].updated > before);
    }

    #[test]
    fn session_settings_roundtrip_via_store() {
        let (store, _tmp) = store();
        let id = store.create("s");
        assert_eq!(store.load_settings(&id), None);

        let settings = SessionSettings {
            mode:                          Some("agent".to_string()),
            model:                         Some("mercury-3".to_string()),
            reasoning_effort:              Some("medium".to_string()),
            selected_agent:                Some("builder-1".to_string()),
            active_skills:                 vec![
                "clean-code".to_string(),
                "communication".to_string(),
            ],
            include_scratchpad_in_context: Some(true),
            tools:                         Some(vec!["read_file".to_string()]),
        };
        store.save_settings(&id, &settings).unwrap();
        assert_eq!(store.load_settings(&id), Some(settings.clone()));
    }

    #[test]
    fn load_settings_missing_id_yields_none() {
        let (store, _tmp) = store();
        assert_eq!(store.load_settings("s-missing"), None);
    }

    #[test]
    fn session_settings_survive_message_and_scratchpad_writes() {
        let (store, _tmp) = store();
        let id = store.create("s");
        let settings = SessionSettings {
            mode: Some("agent".to_string()),
            ..Default::default()
        };
        store.save_settings(&id, &settings).unwrap();

        store.save(
            &id,
            &[SessionMessage {
                role:       "user".into(),
                content:    "hi".into(),
                reasoning:  None,
                tool_calls: None,
            }],
        );
        store.save_scratchpad(&id, "notes");
        assert_eq!(store.load_settings(&id), Some(settings.clone()));

        store.save_settings(&id, &settings).unwrap();
        assert_eq!(store.load(&id).len(), 1);
        assert_eq!(store.load_scratchpad(&id), "notes");
    }

    #[test]
    fn legacy_session_file_loads_without_settings() {
        let (store, tmp) = store();
        let id = store.create("old");
        // Simulate a session file written before settings existed.
        std::fs::write(
            tmp.path().join(format!("{id}.json")),
            r#"{"messages":[],"scratchpad":"notes"}"#,
        )
        .unwrap();
        assert_eq!(store.load_settings(&id), None);
        assert_eq!(store.load_scratchpad(&id), "notes");
    }

    #[test]
    fn save_settings_skips_unset_fields_on_disk() {
        let (store, tmp) = store();
        let id = store.create("s");
        store
            .save_settings(&id, &SessionSettings::default())
            .unwrap();
        let text = std::fs::read_to_string(tmp.path().join(format!("{id}.json"))).unwrap();
        assert!(!text.contains("active_skills"), "{text}");
        assert!(!text.contains("\"mode\""), "{text}");
        assert!(!text.contains("\"model\""), "{text}");
    }

    #[test]
    fn list_sorted_by_updated() {
        let (store, _tmp) = store();
        let a = store.create("a");
        // Ensure a strictly later timestamp for b's creation.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = store.create("b");
        // save() bumps `updated`; save b after a so b sorts first.
        store.save(
            &a,
            &[SessionMessage {
                role:       "user".into(),
                content:    "x".into(),
                reasoning:  None,
                tool_calls: None,
            }],
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
        store.save(
            &b,
            &[SessionMessage {
                role:       "user".into(),
                content:    "y".into(),
                reasoning:  None,
                tool_calls: None,
            }],
        );
        let metas = store.list();
        assert_eq!(metas[0].id, b);
        assert_eq!(metas[1].id, a);
    }

    #[test]
    fn touch_bumps_updated_and_reorders() {
        let (store, _tmp) = store();
        let a = store.create("a");
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = store.create("b");
        // b is newest -> first.
        assert_eq!(store.list()[0].id, b);
        // Touching a moves it to the top.
        std::thread::sleep(std::time::Duration::from_millis(2));
        store.touch(&a);
        let metas = store.list();
        assert_eq!(metas[0].id, a);
        assert_eq!(metas[1].id, b);
    }

    #[test]
    fn next_updated_is_strictly_monotonic_on_sorted_input() {
        // Input is sorted by `updated` descending (as `list()` returns); the
        // next index must be one past the first (newest) element.
        let metas = vec![
            SessionMeta {
                id:      "c".into(),
                title:   String::new(),
                created: 0,
                updated: 7,
            },
            SessionMeta {
                id:      "b".into(),
                title:   String::new(),
                created: 0,
                updated: 3,
            },
            SessionMeta {
                id:      "a".into(),
                title:   String::new(),
                created: 0,
                updated: 1,
            },
        ];
        assert_eq!(next_updated(&metas), 8);
        assert_eq!(next_updated(&[]), 1);
    }

    #[test]
    fn repro_repeated_last_click_ordering() {
        // Regression: with all writes landing in the same millisecond, the
        // clicked session must still sort first. Previously the id tiebreak
        // could place it second (or lower), matching the reported UI flicker.
        let (store, _tmp) = store();
        for _ in 0..8 {
            store.create("s");
        }
        let mut current = store.list()[0].id.clone();
        for _ in 0..12 {
            let metas = store.list();
            let last = metas.last().unwrap().id.clone();
            if last != current {
                // UI switch_session: save previous (bumps it), then touch
                // target.
                store.save(&current, &[]);
                store.touch(&last);
                current = last;
            }
            let metas = store.list();
            assert_eq!(
                metas[0].id,
                current,
                "clicked session must sort first, got {:?}",
                metas.iter().map(|m| &m.id).collect::<Vec<_>>()
            );
        }
    }
}
