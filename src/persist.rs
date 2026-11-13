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
