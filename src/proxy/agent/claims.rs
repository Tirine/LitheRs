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

/// File suffix of a claim queue (next to the lock file of the same path).
pub const QUEUE_SUFFIX: &str = ".queue";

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

/// A queued claim waiting for the current holder to release the path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingClaim {
    /// Identity of the agent waiting in the queue.
    pub agent_id:  String,
    /// Unix seconds when the agent joined the queue.
    pub queued_at: i64,
}

/// Result of an attempted claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// The caller now holds the claim (fresh or already owned).
    Acquired,
    /// The caller was enqueued behind the current holder.
    Queued,
    /// The path is held by another agent and queueing was not requested.
    Conflict,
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

    /// Try to claim `path` for `agent_id`, optionally queueing behind the
    /// current holder instead of failing.
    ///
    /// `Ok(ClaimOutcome::Acquired)` on a fresh claim or a re-claim of an
    /// already-owned path; `Ok(ClaimOutcome::Queued)` when `queue` is set and
    /// another agent holds the path (the caller joins the FIFO queue);
    /// `Ok(ClaimOutcome::Conflict)` otherwise.
    pub fn claim_queueable(
        &self,
        path: &str,
        agent_id: &str,
        queue: bool,
    ) -> Result<ClaimOutcome, String> {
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
                Ok(ClaimOutcome::Acquired)
            },
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                match self.holder(path) {
                    Some(holder) if holder == agent_id => {
                        self.remove_from_queue(path, agent_id);
                        Ok(ClaimOutcome::Acquired)
                    },
                    Some(_) if queue => {
                        self.enqueue(path, agent_id)?;
                        Ok(ClaimOutcome::Queued)
                    },
                    Some(_) => Ok(ClaimOutcome::Conflict),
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

    /// Try to claim `path` for `agent_id` without queueing. Returns
    /// `Ok(true)` on a fresh claim, `Ok(false)` if the path is already claimed
    /// by another agent. Claiming an already-owned path is idempotent.
    pub fn claim(&self, path: &str, agent_id: &str) -> Result<bool, String> {
        Ok(matches!(
            self.claim_queueable(path, agent_id, false)?,
            ClaimOutcome::Acquired
        ))
    }

    /// Release the claim on `path` if it is held by `agent_id`. Returns
    /// whether a claim was released. Errors if the path is held by another
    /// agent. When agents wait in the path's queue, the head of the queue is
    /// promoted to holder automatically.
    pub fn release(&self, path: &str, agent_id: &str) -> Result<bool, String> {
        let lock = self.lock_path(path);
        match self.holder(path) {
            None => Ok(false),
            Some(holder) if holder == agent_id => {
                fs::remove_file(&lock).map_err(|e| format!("release '{}': {e}", path))?;
                self.promote_queue_head(path)?;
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

    /// Full path of the queue file for a workspace-relative `path`.
    fn queue_path(&self, path: &str) -> std::path::PathBuf {
        self.workspace_root
            .join(LOCK_DIR)
            .join(format!("{path}{QUEUE_SUFFIX}"))
    }

    /// Read the queue for `path`; a missing or corrupt file yields empty.
    fn read_queue(&self, path: &str) -> Vec<PendingClaim> {
        std::fs::read_to_string(self.queue_path(path))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Atomically write the queue for `path` (tmp + rename).
    fn write_queue(&self, path: &str, queue: &[PendingClaim]) -> Result<(), String> {
        let queue_path = self.queue_path(path);
        if let Some(parent) = queue_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create queue directory: {e}"))?;
        }
        let tmp = queue_path.with_extension("queue.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(queue).unwrap())
            .map_err(|e| format!("write queue '{}': {e}", path))?;
        fs::rename(&tmp, &queue_path).map_err(|e| format!("rename queue '{}': {e}", path))
    }

    /// Append `agent_id` to the FIFO queue for `path` unless already queued.
    fn enqueue(&self, path: &str, agent_id: &str) -> Result<(), String> {
        let mut queue = self.read_queue(path);
        if !queue.iter().any(|p| p.agent_id == agent_id) {
            queue.push(PendingClaim {
                agent_id:  agent_id.to_string(),
                queued_at: now_unix_secs(),
            });
            self.write_queue(path, &queue)?;
        }
        Ok(())
    }

    /// Remove `agent_id` from the queue for `path` (e.g. after acquiring).
    fn remove_from_queue(&self, path: &str, agent_id: &str) {
        let mut queue = self.read_queue(path);
        let len_before = queue.len();
        queue.retain(|p| p.agent_id != agent_id);
        if queue.len() != len_before {
            let _ = self.write_queue(path, &queue);
        }
    }

    /// Promote the head of `path`'s queue to holder. The lock is written with
    /// `create_new`; if another agent wins the race, the queue is left intact.
    fn promote_queue_head(&self, path: &str) -> Result<(), String> {
        let Some(next) = self.read_queue(path).into_iter().next() else {
            return Ok(());
        };
        let lock = self.lock_path(path);
        let claim = Claim {
            path:       path.to_string(),
            agent_id:   next.agent_id.clone(),
            claimed_at: now_unix_secs(),
        };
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
                self.remove_from_queue(path, &next.agent_id);
                Ok(())
            },
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(format!("promote queue '{}': {e}", path)),
        }
    }

    /// The queue for `path`, in FIFO order.
    pub fn queue(&self, path: &str) -> Vec<PendingClaim> { self.read_queue(path) }

    /// Every non-empty queue under the workspace, sorted by path
    /// (deterministic), as (path, queue) pairs.
    pub fn queue_all(&self) -> Vec<(String, Vec<PendingClaim>)> {
        let mut out = Vec::new();
        let root = self.workspace_root.join(LOCK_DIR);
        collect_queues(&root, &root, &mut out);
        out.sort_by(|a, b| a.0.cmp(&b.0));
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

/// Recursively collect queues below `dir`. `root` is the lock dir itself;
/// stored paths are relative to the workspace root.
fn collect_queues(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<PendingClaim>)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_queues(root, &path, out);
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let Some(stripped) = rel.to_str().and_then(|s| s.strip_suffix(QUEUE_SUFFIX)) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(queue) = serde_json::from_str::<Vec<PendingClaim>>(&text)
            && !queue.is_empty()
        {
            out.push((stripped.to_string(), queue));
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

    #[test]
    fn enqueue_behind_holder_and_transfer_on_release() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        store.claim("a.txt", "agent-a").unwrap();

        assert_eq!(
            store.claim_queueable("a.txt", "agent-b", true).unwrap(),
            ClaimOutcome::Queued
        );
        assert_eq!(store.queue("a.txt").len(), 1);
        assert_eq!(store.queue("a.txt")[0].agent_id, "agent-b");

        // Release promotes the queued agent to holder.
        assert!(store.release("a.txt", "agent-a").unwrap());
        assert_eq!(store.holder("a.txt").as_deref(), Some("agent-b"));
        assert!(store.queue("a.txt").is_empty());
        // The promoted agent can re-claim idempotently.
        assert!(store.claim("a.txt", "agent-b").unwrap());
    }

    #[test]
    fn queue_on_free_path_acquires_without_queue_file() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        assert_eq!(
            store.claim_queueable("a.txt", "agent-a", true).unwrap(),
            ClaimOutcome::Acquired
        );
        assert!(store.queue("a.txt").is_empty());
    }

    #[test]
    fn duplicate_enqueue_is_single_entry() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        store.claim("a.txt", "agent-a").unwrap();
        store.claim_queueable("a.txt", "agent-b", true).unwrap();
        store.claim_queueable("a.txt", "agent-b", true).unwrap();
        assert_eq!(store.queue("a.txt").len(), 1);
    }

    #[test]
    fn queue_all_lists_only_non_empty_queues_sorted() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        store.claim("z.rs", "agent-a").unwrap();
        store.claim("a.rs", "agent-b").unwrap();
        store.claim_queueable("z.rs", "agent-c", true).unwrap();
        store.claim_queueable("a.rs", "agent-d", true).unwrap();

        let all = store.queue_all();
        let paths: Vec<&str> = all.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["a.rs", "z.rs"]);
        assert_eq!(all[0].1[0].agent_id, "agent-d");
        assert_eq!(all[1].1[0].agent_id, "agent-c");
    }

    #[test]
    fn queue_does_not_apply_without_queue_flag() {
        let tmp = TempDir::new().unwrap();
        let store = ClaimStore::new(tmp.path().to_path_buf());
        store.claim("a.txt", "agent-a").unwrap();
        assert_eq!(
            store.claim_queueable("a.txt", "agent-b", false).unwrap(),
            ClaimOutcome::Conflict
        );
        assert!(store.queue("a.txt").is_empty());
    }
}
