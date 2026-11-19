use {
    super::file_tools::validate_path,
    std::path::{Path, PathBuf},
};

/// One entry in a directory listing.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeEntry {
    pub name:     String,
    /// Path relative to the workspace root (used as the tree key).
    pub rel_path: PathBuf,
    /// Whether this entry is a directory that can be expanded.
    pub is_dir:   bool,
}

/// List the immediate children of `rel_path` under the workspace root.
///
/// - Safety: `rel_path` goes through `validate_path` (rejects absolute paths
///   and `..` traversal). Entries are named deterministically (`name` sort).
/// - Symlinks are reported as leaves (`is_dir = false`) so the tree cannot
///   recurse into a symlinked directory (cycle prevention). The entry is still
///   listed under its own name.
pub fn read_dir_entries(workspace_root: &Path, rel_path: &str) -> Result<Vec<TreeEntry>, String> {
    let dir = validate_path(workspace_root, rel_path)?;
    let mut entries = Vec::new();

    let rd =
        std::fs::read_dir(&dir).map_err(|e| format!("failed to read dir '{}': {}", rel_path, e))?;
    for entry in rd {
        let entry =
            entry.map_err(|e| format!("failed to read dir entry in '{}': {}", rel_path, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let abs_path = entry.path();
        let rel = abs_path
            .strip_prefix(workspace_root)
            .map_err(|_| format!("entry escapes workspace root: {}", name))?
            .to_path_buf();

        // symlink_metadata does not follow symlinks, so we can distinguish a
        // symlink from a real file/dir without triggering a cycle.
        let meta = std::fs::symlink_metadata(&abs_path)
            .map_err(|e| format!("failed to stat '{}': {}", name, e))?;
        let is_dir = meta.is_dir() && !meta.file_type().is_symlink();

        entries.push(TreeEntry {
            name,
            rel_path: rel,
            is_dir,
        });
    }

    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(root: &Path, rel: &str, content: &str) {
        let full = root.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }

    #[test]
    fn lists_sorted_entries() {
        let tmp = std::env::temp_dir().join(format!("lithe_tree_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        write_file(&tmp, "b.txt", "b");
        write_file(&tmp, "a.txt", "a");
        std::fs::create_dir_all(tmp.join("sub")).unwrap();
        write_file(&tmp, "sub/c.txt", "c");

        let entries = read_dir_entries(&tmp, "").unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].name, "a.txt");
        assert!(!entries[0].is_dir);
        assert_eq!(entries[1].name, "b.txt");
        assert_eq!(entries[2].name, "sub");
        assert!(entries[2].is_dir);

        let sub = read_dir_entries(&tmp, "sub").unwrap();
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].name, "c.txt");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_traversal_and_absolute() {
        let tmp = std::env::temp_dir().join(format!("lithe_tree_abs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        assert!(read_dir_entries(&tmp, "..").is_err());
        assert!(read_dir_entries(&tmp, "/etc").is_err());
        assert!(read_dir_entries(&tmp, "a/../../b").is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_is_leaf_not_dir() {
        let tmp = std::env::temp_dir().join(format!("lithe_tree_sym_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::create_dir_all(tmp.join("real")).unwrap();
        std::os::unix::fs::symlink(tmp.join("real"), tmp.join("link")).unwrap();

        let entries = read_dir_entries(&tmp, "").unwrap();
        let link = entries
            .iter()
            .find(|e| e.name == "link")
            .expect("link entry");
        assert!(!link.is_dir, "symlink must be reported as a leaf");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
