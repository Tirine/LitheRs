//! Advisory file claiming (Phase 78): a lock-file protocol that prevents
//! concurrent agent edits on the same file.
//!
//! Each claim is a JSON lock file on disk under
//! `<workspace_root>/.lithe_locks/<path>.lock`, created atomically
//! (`create_new`), so only one agent can win a claim even across processes.
//! The owner's agent id is stored inside the lock file. Releasing removes the
//! file; a claim is idempotent for its owner.

use {
    serde::{Deserialize, Serialize},
    std::{fs, io::Write as _, path::Path},
};

/// Directory (relative to the workspace root) that holds claim lock files.
pub const LOCK_DIR: &str = ".lithe_locks";

/// A single stored claim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    /// Workspace-relative path of the claimed file.
    pub path:       String,
    /// Identity of the claiming agent.
    pub agent_id:   String,
    /// Unix seconds when the claim was made.
    pub claimed_at: i64,
}

/// Advisory lock store rooted at a workspace. Stateless: every operation
/// reads/writes lock files directly, so concurrent processes agree on the
/// same state without shared memory.
#[derive(Debug, Clone)]
pub struct ClaimStore {
    workspace_root: std::path::PathBuf,
}

impl ClaimStore {
    pub fn new(workspace_root: std::path::PathBuf) -> Self { Self { workspace_root } }

    /// The workspace root this store operates on.
    pub fn workspace_root(&self) -> &Path { &self.workspace_root }

    /// Full path of the lock file for a workspace-relative `path`.
    fn lock_path(&self, path: &str) -> std::path::PathBuf {
        self.workspace_root
            .join(LOCK_DIR)
            .join(format!("{path}.lock"))
    }

    /// Try to claim `path` for `agent_id`.
    ///
    /// Returns `Ok(true)` on a fresh claim, `Ok(false)` if the path is
    /// already claimed by another agent. Claiming an already-owned path is
    /// idempotent and succeeds.
    pub fn claim(&self, path: &str, agent_id: &str) -> Result<bool, String> {
        let lock = self.lock_path(path);
        let claim = Claim {
            path:       path.to_string(),
            agent_id:   agent_id.to_string(),
            claimed_at: now_unix_secs(),
        };
        if let Some(parent) = lock.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create lock directory: {e}"))?;
        }
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
        {
            Ok(mut f) => {
                let bytes = serde_json::to_vec_pretty(&claim)
                    .map_err(|e| format!("serialize claim: {e}"))?;
                f.write_all(&bytes)
                    .map_err(|e| format!("write claim: {e}"))?;
                Ok(true)
            },
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                match self.holder(path) {
                    Some(holder) if holder == agent_id => Ok(true),
                    Some(_) => Ok(false),
                    None => {
                        // Lock file exists but is unreadable/corrupt: refuse
                        // to overwrite blindly; surface the underlying issue.
                        Err("claim lock exists but could not be read".to_string())
                    },
                }
            },
            Err(e) => Err(format!("claim '{}': {e}", path)),
        }
    }

    /// Release the claim on `path` if it is held by `agent_id`. Returns
    /// whether a claim was released. Errors if the path is held by another
    /// agent.
    pub fn release(&self, path: &str, agent_id: &str) -> Result<bool, String> {
        let lock = self.lock_path(path);
        match self.holder(path) {
            None => Ok(false),
            Some(holder) if holder == agent_id => {
                fs::remove_file(&lock).map_err(|e| format!("release '{}': {e}", path))?;
                Ok(true)
            },
            Some(_) => Err(format!("'{}' is claimed by another agent", path)),
        }
    }

    /// The agent id currently holding `path`, if any.
    pub fn holder(&self, path: &str) -> Option<String> {
        let lock = self.lock_path(path);
        let text = fs::read_to_string(&lock).ok()?;
        serde_json::from_str::<Claim>(&text)
            .ok()
            .map(|c| c.agent_id)
    }

    /// Every claim under the workspace, sorted by path (deterministic).
    pub fn list(&self) -> Vec<Claim> {
        let mut out = Vec::new();
        let root = self.workspace_root.join(LOCK_DIR);
        collect_claims(&root, &root, &mut out);
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }
}

/// Recursively collect claims below `dir`. `root` is the lock dir itself;
/// stored paths are relative to the workspace root.
fn collect_claims(root: &Path, dir: &Path, out: &mut Vec<Claim>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_claims(root, &path, out);
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(mut claim) = serde_json::from_str::<Claim>(&text)
            && let Ok(rel) = path.strip_prefix(root)
            && let Some(stripped) = rel.to_str().and_then(|s| s.strip_suffix(".lock"))
        {
            claim.path = stripped.to_string();
            out.push(claim);
        }
    }
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use {super::*, tempfile::TempDir};

    #[test]
    fn claim_creates_lock_and_is_idempotent_for_owner() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        assert!(store.claim("src/main.rs", "agent-a").unwrap());
        assert!(store.claim("src/main.rs", "agent-a").unwrap());
        assert_eq!(store.holder("src/main.rs").as_deref(), Some("agent-a"));
    }

    #[test]
    fn conflict_is_rejected_for_other_agent() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        assert!(store.claim("a.txt", "agent-a").unwrap());
        assert!(!store.claim("a.txt", "agent-b").unwrap());
        assert_eq!(store.holder("a.txt").as_deref(), Some("agent-a"));
    }

    #[test]
    fn release_removes_owned_claim() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        store.claim("a.txt", "agent-a").unwrap();
        assert!(store.release("a.txt", "agent-a").unwrap());
        assert!(store.holder("a.txt").is_none());
        assert!(!store.release("a.txt", "agent-a").unwrap());
    }

    #[test]
    fn release_denied_when_not_owner() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        store.claim("a.txt", "agent-a").unwrap();
        assert!(store.release("a.txt", "agent-b").is_err());
        assert_eq!(store.holder("a.txt").as_deref(), Some("agent-a"));
    }

    #[test]
    fn list_is_path_sorted_and_includes_nested_paths() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        store.claim("z.rs", "agent-a").unwrap();
        store.claim("deep/nested/x.rs", "agent-b").unwrap();
        store.claim("a.rs", "agent-c").unwrap();
        let claims = store.list();
        let paths: Vec<&str> = claims.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["a.rs", "deep/nested/x.rs", "z.rs"]);
        assert_eq!(claims[1].agent_id, "agent-b");
    }

    #[test]
    fn claim_stores_claimant_metadata() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        store.claim("a.txt", "agent-a").unwrap();
        let claims = store.list();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].path, "a.txt");
        assert_eq!(claims[0].agent_id, "agent-a");
        assert!(claims[0].claimed_at > 0);
    }
}
