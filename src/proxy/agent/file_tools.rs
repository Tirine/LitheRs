use {
    super::{pending_edits::PendingEdits, tool::Tool},
    serde_json::{Value, json},
    std::{
        path::{Component, Path, PathBuf},
        sync::Arc,
    },
};

/// Helper to validate a path against the workspace root, rejecting absolute
/// paths and traversal attempts.
pub fn validate_path(workspace_root: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel_path);
    if p.is_absolute() {
        return Err(format!("absolute path not allowed: {}", rel_path));
    }
    for comp in p.components() {
        match comp {
            Component::ParentDir => {
                return Err(format!("path traversal ('..') not allowed: {}", rel_path));
            },
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("invalid path component in: {}", rel_path));
            },
            Component::CurDir | Component::Normal(_) => {},
        }
    }
    let full = workspace_root.join(p);
    // Ensure the canonicalized/resolved path starts with the workspace root (if
    // it exists) or check components structurally. Since file might not
    // exist yet (write_file), structural check above + joining is robust.
    Ok(full)
}

/// Tool to read a file from the workspace. When constructed with a pending
/// edit store (agent mode), reads overlay staged content so an agent sees its
/// own unapplied edits.
pub struct ReadFileTool {
    workspace_root: PathBuf,
    pending:        Option<Arc<PendingEdits>>,
}

impl ReadFileTool {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root,
            pending: None,
        }
    }

    pub fn with_pending(workspace_root: PathBuf, pending: Arc<PendingEdits>) -> Self {
        Self {
            workspace_root,
            pending: Some(pending),
        }
    }
}

impl Tool for ReadFileTool {
    fn name(&self) -> &str { "read_file" }

    fn description(&self) -> &str { "Read the contents of a file relative to the workspace root." }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Relative path to the file to read."
                }
            },
            "required": ["path"]
        })
    }

    fn execute(&self, args: &Value) -> Result<String, String> {
        let path_str = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'path' argument".to_string())?;
        if let Some(pending) = &self.pending
            && let Some(content) = pending.staged(path_str)
        {
            return Ok(content);
        }
        let target = validate_path(&self.workspace_root, path_str)?;
        std::fs::read_to_string(&target)
            .map_err(|e| format!("failed to read file '{}': {}", path_str, e))
    }
}

/// Tool to write a file in the workspace. In agent mode (constructed with a
/// pending edit store) writes are staged rather than written to disk; the
/// Pending Changes panel applies them.
pub struct WriteFileTool {
    workspace_root: PathBuf,
    pending:        Option<Arc<PendingEdits>>,
}

impl WriteFileTool {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root,
            pending: None,
        }
    }

    pub fn with_pending(workspace_root: PathBuf, pending: Arc<PendingEdits>) -> Self {
        Self {
            workspace_root,
            pending: Some(pending),
        }
    }
}

impl Tool for WriteFileTool {
    fn name(&self) -> &str { "write_file" }

    fn description(&self) -> &str { "Write text content to a file relative to the workspace root." }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Relative path to the file to write."
                },
                "content": {
                    "type": "string",
                    "description": "Text content to write into the file."
                }
            },
            "required": ["path", "content"]
        })
    }

    fn execute(&self, args: &Value) -> Result<String, String> {
        let path_str = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'path' argument".to_string())?;
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'content' argument".to_string())?;
        if let Some(pending) = &self.pending {
            pending.stage(path_str, content, &self.workspace_root);
            return Ok(format!(
                "Staged write to {} ({} bytes). The change is pending approval and will be \
                 written to disk only when applied in the Pending Changes panel.",
                path_str,
                content.len(),
            ));
        }
        let target = validate_path(&self.workspace_root, path_str)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create parent directories: {}", e))?;
        }
        std::fs::write(&target, content)
            .map_err(|e| format!("failed to write file '{}': {}", path_str, e))?;
        Ok(format!(
            "Successfully wrote {} bytes to {}",
            content.len(),
            path_str
        ))
    }
}

#[cfg(test)]
mod tests {
    use {super::*, std::sync::Arc, tempfile::TempDir};

    #[test]
    fn validate_path_accepts_relative() {
        let tmp = TempDir::new().unwrap();
        let p = validate_path(tmp.path(), "src/main.rs");
        assert!(p.is_ok());
        assert!(p.unwrap().ends_with("src/main.rs"));
    }

    #[test]
    fn validate_path_rejects_absolute() {
        let tmp = TempDir::new().unwrap();
        let res = validate_path(tmp.path(), "/etc/passwd");
        assert!(res.is_err());
    }

    #[test]
    fn validate_path_rejects_traversal() {
        let tmp = TempDir::new().unwrap();
        let res = validate_path(tmp.path(), "src/../../secret.txt");
        assert!(res.is_err());
    }

    #[test]
    fn read_and_write_file_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let writer = WriteFileTool::new(tmp.path().to_path_buf());
        let reader = ReadFileTool::new(tmp.path().to_path_buf());

        let write_res = writer.execute(&json!({
            "path": "hello.txt",
            "content": "Hello, LitheRs Agent!"
        }));
        assert!(write_res.is_ok());

        let read_res = reader.execute(&json!({
            "path": "hello.txt"
        }));
        assert_eq!(read_res.unwrap(), "Hello, LitheRs Agent!");
    }

    #[test]
    fn write_file_creates_nested_directories() {
        let tmp = TempDir::new().unwrap();
        let writer = WriteFileTool::new(tmp.path().to_path_buf());

        let res = writer.execute(&json!({
            "path": "deep/nested/dir/file.rs",
            "content": "fn main() {}"
        }));
        assert!(res.is_ok());
        assert!(tmp.path().join("deep/nested/dir/file.rs").exists());
    }

    #[test]
    fn write_file_rejects_unsafe_paths() {
        let tmp = TempDir::new().unwrap();
        let writer = WriteFileTool::new(tmp.path().to_path_buf());

        let res = writer.execute(&json!({
            "path": "../../outside.txt",
            "content": "nope"
        }));
        assert!(res.is_err());
        assert!(!tmp.path().join("outside.txt").exists());
    }

    #[test]
    fn write_with_pending_stages_without_writing() {
        let tmp = TempDir::new().unwrap();
        let pending = Arc::new(PendingEdits::new());
        let writer = WriteFileTool::with_pending(tmp.path().to_path_buf(), pending.clone());

        let res = writer.execute(&json!({
            "path": "a.txt",
            "content": "staged"
        }));
        assert!(res.is_ok());
        assert!(res.unwrap().contains("Staged"));
        assert!(!tmp.path().join("a.txt").exists());
        assert_eq!(pending.staged("a.txt").as_deref(), Some("staged"));
    }

    #[test]
    fn read_with_pending_overlays_staged_content() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("a.txt"), "disk").unwrap();
        let pending = Arc::new(PendingEdits::new());
        pending.stage("a.txt", "staged", tmp.path());
        let reader = ReadFileTool::with_pending(tmp.path().to_path_buf(), pending);

        let res = reader.execute(&json!({ "path": "a.txt" }));
        assert_eq!(res.unwrap(), "staged");
    }

    #[test]
    fn read_direct_reads_disk_not_staged() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("a.txt"), "disk").unwrap();
        let pending = Arc::new(PendingEdits::new());
        pending.stage("a.txt", "staged", tmp.path());
        let reader = ReadFileTool::new(tmp.path().to_path_buf());

        let res = reader.execute(&json!({ "path": "a.txt" }));
        assert_eq!(res.unwrap(), "disk");
    }
}
