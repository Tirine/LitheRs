use {
    crate::{limiter::LimiterSnapshot, router::Router, sigcache::SignatureCache},
    std::{
        collections::HashMap,
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
        time::Duration,
    },
};

/// Atomically write limiter snapshots to `path` (temp file + rename).
pub fn write_state(path: &Path, snapshots: &[(String, LimiterSnapshot)]) -> anyhow::Result<()> {
    let json = serde_json::to_vec_pretty(snapshots)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Load persisted snapshots; a missing file yields empty state.
pub fn load_state(path: &Path) -> anyhow::Result<Vec<(String, LimiterSnapshot)>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

/// Spawn a background task that periodically persists the active router's
/// limiter state (the router may be swapped by config hot-reload). Returns the
/// handle; abort it at shutdown after a final write.
pub fn spawn_writer(
    router_lock: Arc<std::sync::RwLock<Arc<Router>>>,
    path: PathBuf,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        loop {
            ticker.tick().await;
            let router = router_lock.read().unwrap().clone();
            let snap = router.limiter_snapshot();
            if let Err(error) = write_state(&path, &snap) {
                tracing::warn!(%error, "failed to persist limiter state");
            }
        }
    })
}

/// Write the signature cache map to `path`, atomically.
pub fn write_signatures(path: &Path, signatures: &HashMap<String, String>) -> anyhow::Result<()> {
    let json = serde_json::to_vec_pretty(signatures)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Load persisted signature cache entries; a missing file yields empty state.
pub fn load_signatures(path: &Path) -> anyhow::Result<HashMap<String, String>> {
    if !path.exists() {
        return Ok(HashMap::new());
    }
    let text = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

/// Spawn a background task that periodically persists the signature cache.
pub fn spawn_signature_writer(
    cache: Arc<Mutex<SignatureCache>>,
    path: PathBuf,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        loop {
            ticker.tick().await;
            let snap = cache.lock().unwrap().snapshot();
            if let Err(error) = write_signatures(&path, &snap) {
                tracing::warn!(%error, "failed to persist signature cache");
            }
        }
    })
}

/// Board message for workspace and global communication.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BoardMessage {
    pub id:            u64,
    pub sender:        String,
    pub timestamp:     i64,
    pub text:          String,
    /// Recipient agent ids; empty means broadcast to everyone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_agents: Vec<String>,
    /// True when the sender expects a reply to this message (a request).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_reply:  Option<bool>,
    /// Id of the message this message answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to:      Option<u64>,
}

/// Board storage for workspace and global communication.
#[derive(Debug, Clone)]
pub struct BoardStore {
    pub workspace_root: PathBuf,
    pub global_path:    PathBuf,
}

impl BoardStore {
    pub fn new(workspace_root: PathBuf) -> Self {
        let home = std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let global_dir = home.join(".lithe_boards");
        let _ = std::fs::create_dir_all(&global_dir);
        let global_path = global_dir.join("global_board.json");
        Self {
            workspace_root,
            global_path,
        }
    }

    pub fn read_workspace_messages(&self) -> anyhow::Result<Vec<BoardMessage>> {
        let dir = self.workspace_root.join(".lithe_boards");
        let path = dir.join("workspace_board.json");
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text = std::fs::read_to_string(&path)?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn append_workspace_message(&self, message: BoardMessage) -> anyhow::Result<()> {
        let dir = self.workspace_root.join(".lithe_boards");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("workspace_board.json");
        let mut messages = self.read_workspace_messages()?;
        messages.push(message);
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&messages)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn read_global_messages(&self) -> anyhow::Result<Vec<BoardMessage>> {
        if !self.global_path.exists() {
            return Ok(Vec::new());
        }
        let text = std::fs::read_to_string(&self.global_path)?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn append_global_message(&self, message: BoardMessage) -> anyhow::Result<()> {
        let mut messages = self.read_global_messages()?;
        messages.push(message);
        let tmp = self.global_path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&messages)?)?;
        std::fs::rename(&tmp, &self.global_path)?;
        Ok(())
    }

    /// Messages on either board targeted at `agent_id` with id above the
    /// agent's read watermark, sorted by id (deterministic). The `String` is
    /// the scope label ("workspace"/"global").
    pub fn unread_targeted(&self, agent_id: &str) -> anyhow::Result<Vec<(String, BoardMessage)>> {
        let mut out = Vec::new();
        for (scope, path, read_path) in self.board_files() {
            if !path.exists() {
                continue;
            }
            let messages: Vec<BoardMessage> =
                serde_json::from_str(&std::fs::read_to_string(&path)?)?;
            let mark = read_marks(&read_path).get(agent_id).copied().unwrap_or(0);
            for m in messages {
                if m.target_agents.iter().any(|t| t == agent_id) && m.id > mark {
                    out.push((scope.clone(), m));
                }
            }
        }
        out.sort_by_key(|(_, m)| m.id);
        Ok(out)
    }

    /// Advance the agent's read watermark on each board to the highest id of
    /// messages targeted at that agent. Broadcast messages never advance the
    /// watermark, so a later-arriving targeted message is never skipped.
    pub fn mark_targeted_read(&self, agent_id: &str) -> anyhow::Result<()> {
        for (_, path, read_path) in self.board_files() {
            if !path.exists() {
                continue;
            }
            let messages: Vec<BoardMessage> =
                serde_json::from_str(&std::fs::read_to_string(&path)?)?;
            let Some(max_targeted) = messages
                .iter()
                .filter(|m| m.target_agents.iter().any(|t| t == agent_id))
                .map(|m| m.id)
                .max()
            else {
                continue;
            };
            let mut marks = read_marks(&read_path);
            let entry = marks.entry(agent_id.to_string()).or_insert(0);
            *entry = (*entry).max(max_targeted);
            write_marks(&read_path, &marks)?;
        }
        Ok(())
    }

    /// The (scope label, board file, read-marks file) triple for both boards.
    fn board_files(&self) -> [(String, PathBuf, PathBuf); 2] {
        let ws_dir = self.workspace_root.join(".lithe_boards");
        [
            (
                "workspace".to_string(),
                ws_dir.join("workspace_board.json"),
                ws_dir.join("workspace_read_state.json"),
            ),
            (
                "global".to_string(),
                self.global_path.clone(),
                PathBuf::from(format!("{}_read_state", self.global_path.display())),
            ),
        ]
    }
}

/// Load a board's per-agent read watermark map; a missing file yields empty.
fn read_marks(path: &Path) -> HashMap<String, u64> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Atomically write a board's per-agent read watermark map (temp + rename).
fn write_marks(path: &Path, marks: &HashMap<String, u64>) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(marks)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use {super::*, tempfile::TempDir};

    fn board_message(id: u64, sender: &str, targets: &[&str]) -> BoardMessage {
        BoardMessage {
            id,
            sender: sender.to_string(),
            timestamp: id as i64,
            text: format!("msg {id}"),
            target_agents: targets.iter().map(|s| s.to_string()).collect(),
            expect_reply: None,
            reply_to: None,
        }
    }

    fn store(tmp: &TempDir) -> BoardStore {
        BoardStore {
            workspace_root: tmp.path().to_path_buf(),
            global_path:    tmp.path().join("global.json"),
        }
    }

    #[test]
    fn unread_targeted_reports_only_recipient_messages() {
        let tmp = TempDir::new().unwrap();
        let s = store(&tmp);
        s.append_workspace_message(board_message(1, "alice", &["a"]))
            .unwrap();
        s.append_workspace_message(board_message(2, "alice", &[]))
            .unwrap();

        let unread = s.unread_targeted("a").unwrap();
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].0, "workspace");
        assert_eq!(unread[0].1.id, 1);
        // A non-recipient sees nothing; broadcast is not targeted.
        assert!(s.unread_targeted("b").unwrap().is_empty());
    }

    #[test]
    fn targeted_read_is_per_agent_and_covers_both_boards() {
        let tmp = TempDir::new().unwrap();
        let s = store(&tmp);
        s.append_workspace_message(board_message(1, "alice", &["a", "b"]))
            .unwrap();
        s.append_global_message(board_message(3, "bob", &["a"]))
            .unwrap();

        assert_eq!(s.unread_targeted("a").unwrap().len(), 2);
        assert_eq!(s.unread_targeted("b").unwrap().len(), 1);

        s.mark_targeted_read("a").unwrap();
        assert!(s.unread_targeted("a").unwrap().is_empty());
        // b's own unread message is unaffected.
        assert_eq!(s.unread_targeted("b").unwrap().len(), 1);
        // Marking again is a no-op.
        s.mark_targeted_read("a").unwrap();
        assert!(s.unread_targeted("a").unwrap().is_empty());
    }

    #[test]
    fn watermark_never_skips_later_targeted_message() {
        let tmp = TempDir::new().unwrap();
        let s = store(&tmp);
        // Targeted id 5, then a broadcast with a higher id, then another
        // targeted message appended later with a lower id. The watermark must
        // follow targeted messages, not the overall max, or id 7 would be
        // skipped.
        s.append_workspace_message(board_message(5, "a", &["x"]))
            .unwrap();
        s.append_workspace_message(board_message(10, "a", &[]))
            .unwrap();
        s.mark_targeted_read("x").unwrap();
        s.append_workspace_message(board_message(7, "b", &["x"]))
            .unwrap();

        let unread = s.unread_targeted("x").unwrap();
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].1.id, 7);
    }
}
