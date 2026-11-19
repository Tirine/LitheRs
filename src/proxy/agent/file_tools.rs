use {
    super::tool::Tool,
    serde_json::{Value, json},
    std::path::{Component, Path, PathBuf},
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

/// Tool to read a file from the workspace.
pub struct ReadFileTool {
    workspace_root: PathBuf,
}

impl ReadFileTool {
    pub fn new(workspace_root: PathBuf) -> Self { Self { workspace_root } }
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
        let target = validate_path(&self.workspace_root, path_str)?;
        std::fs::read_to_string(&target)
            .map_err(|e| format!("failed to read file '{}': {}", path_str, e))
    }
}

/// Tool to write a file in the workspace.
pub struct WriteFileTool {
    workspace_root: PathBuf,
}

impl WriteFileTool {
    pub fn new(workspace_root: PathBuf) -> Self { Self { workspace_root } }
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
    use {super::*, tempfile::TempDir};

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
}
