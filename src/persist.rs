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
    pub id:           u64,
    pub sender:       String,
    pub timestamp:    i64,
    pub text:         String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_agent: Option<String>,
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
}
