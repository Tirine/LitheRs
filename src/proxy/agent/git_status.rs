//! Workspace git status for the file tree (modified / staged / untracked
//! markers). Engine-first: the porcelain parser is pure and unit-tested; the
//! shell-out wrapper is a thin veneer on top.
//!
//! Markers are best-effort: if `git` is unavailable or the workspace is not a
//! repository, `GitStatus::is_repo` is false and no entries are produced.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// Git state of one workspace path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileStatus {
    /// Change staged in the index (first porcelain column set).
    pub staged:    bool,
    /// Tracked file with unstaged working-tree changes (second column M/D).
    pub modified:  bool,
    /// Untracked file or directory (`??`).
    pub untracked: bool,
}

impl FileStatus {
    /// True when the path carries at least one marker.
    pub fn is_clean(&self) -> bool { !self.staged && !self.modified && !self.untracked }
}

/// Result of scanning the workspace for git status.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GitStatus {
    /// True if the workspace root is inside a git repository.
    pub is_repo: bool,
    /// Status keyed by path relative to the workspace root.
    pub entries: HashMap<PathBuf, FileStatus>,
}

/// Unified diff text for one workspace path.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileDiff {
    /// Path relative to the workspace root.
    pub path: PathBuf,
    /// Unified diff text produced by `git diff` for this path.
    pub diff: String,
}

/// Distinct git states for the workspace tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Modified,
    Staged,
    Untracked,
}

/// Precedence for displaying markers when several apply (staged wins).
pub fn display_kind(status: FileStatus) -> Option<StatusKind> {
    if status.staged {
        Some(StatusKind::Staged)
    } else if status.modified {
        Some(StatusKind::Modified)
    } else if status.untracked {
        Some(StatusKind::Untracked)
    } else {
        None
    }
}

/// Run `git status --porcelain=v1` in `workspace_root` and parse the result.
/// Never fails on `git` absence or a non-repository: both degrade to an empty
/// `GitStatus` with `is_repo = false`.
pub fn worktree_status(workspace_root: &Path) -> GitStatus {
    let output = match std::process::Command::new("git")
        .arg("-C")
        .arg(workspace_root)
        .args(["status", "--porcelain=v1"])
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => return GitStatus::default(),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    GitStatus {
        is_repo: true,
        entries: parse_porcelain(&text),
    }
}

/// Collect unified diffs for every tracked file with staged or unstaged
/// changes. Reuses `worktree_status` to find which paths to diff, then runs
/// `git diff HEAD -- <path>` per changed file. Degrades to an empty list when
/// `git` is unavailable, the workspace is not a repository, or there is no
/// HEAD commit yet; untracked files have no diff against HEAD and are skipped.
pub fn worktree_diffs(workspace_root: &Path) -> Vec<FileDiff> {
    let status = worktree_status(workspace_root);
    if !status.is_repo {
        return Vec::new();
    }

    let mut paths: Vec<&PathBuf> = status
        .entries
        .iter()
        .filter(|(_, s)| s.staged || s.modified)
        .map(|(p, _)| p)
        .collect();
    // Deterministic order for reproducible rendering.
    paths.sort();

    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let output = match std::process::Command::new("git")
            .arg("-C")
            .arg(workspace_root)
            .args(["diff", "--no-ext-diff", "--unified=3", "HEAD", "--"])
            .arg(path)
            .output()
        {
            Ok(output) if output.status.success() => output,
            _ => continue,
        };
        let diff = String::from_utf8_lossy(&output.stdout);
        if !diff.trim().is_empty() {
            out.push(FileDiff {
                path: path.clone(),
                diff: diff.into_owned(),
            });
        }
    }
    out
}

/// Parse `git status --porcelain=v1` text into per-path file status.
///
/// Handles two-column status codes, rename/copy (`old -> new`) destinations,
/// and the quoted path form git uses for special characters.
pub fn parse_porcelain(text: &str) -> HashMap<PathBuf, FileStatus> {
    let mut out: HashMap<PathBuf, FileStatus> = HashMap::new();
    for line in text.lines() {
        if line.len() < 3 {
            continue;
        }
        let bytes = line.as_bytes();
        let x = bytes[0] as char;
        let y = bytes[1] as char;
        // Porcelain is `XY <path>`: skip the space after the status pair.
        let mut path = &line[3..];

        // Rename/copy: porcelain emits `old -> new`; keep the destination.
        if let Some(pos) = path.find(" -> ") {
            path = &path[pos + 4..];
        }
        // Unquote `"path"` when git quoted it.
        let path = if path.len() >= 2 && path.starts_with('"') && path.ends_with('"') {
            &path[1..path.len() - 1]
        } else {
            path
        };
        // Directory entries (`?? dir/`) keep a trailing slash; match the tree's
        // rel_path keys by trimming it.
        let rel = PathBuf::from(path.trim_end_matches('/'));

        let entry = out.entry(rel).or_default();
        entry.untracked |= x == '?' && y == '?';
        entry.staged |= x != ' ' && x != '?';
        entry.modified |= y == 'M' || y == 'D';
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unstaged_modified() {
        let map = parse_porcelain(" M src/lib.rs\n");
        let st = map.get(&PathBuf::from("src/lib.rs")).unwrap();
        assert!(st.modified);
        assert!(!st.staged && !st.untracked);
    }

    #[test]
    fn staged_and_modified() {
        let map = parse_porcelain("MM src/lib.rs\n");
        let st = map.get(&PathBuf::from("src/lib.rs")).unwrap();
        assert!(st.staged && st.modified);
    }

    #[test]
    fn staged_add_and_delete() {
        let map = parse_porcelain("A  new.rs\nD  old.rs\n");
        assert!(map.get(&PathBuf::from("new.rs")).unwrap().staged);
        assert!(map.get(&PathBuf::from("old.rs")).unwrap().staged);
        assert!(!map.get(&PathBuf::from("old.rs")).unwrap().modified);
    }

    #[test]
    fn untracked_file_and_dir() {
        let map = parse_porcelain("?? scratch.txt\n?? sub/\n");
        let file = map.get(&PathBuf::from("scratch.txt")).unwrap();
        assert!(file.untracked && !file.staged && !file.modified);
        // Directory trailing slash is trimmed to match rel_path keys.
        assert!(map.contains_key(&PathBuf::from("sub")));
    }

    #[test]
    fn rename_uses_destination() {
        let map = parse_porcelain("R  old.rs -> new.rs\n");
        assert!(map.get(&PathBuf::from("new.rs")).unwrap().staged);
        assert!(!map.contains_key(&PathBuf::from("old.rs")));
    }

    #[test]
    fn quoted_path_handling() {
        let map = parse_porcelain(" M \"a b.rs\"\n");
        assert!(map.get(&PathBuf::from("a b.rs")).unwrap().modified);
    }

    #[test]
    fn empty_input_yields_no_entries() {
        assert!(parse_porcelain("").is_empty());
    }

    #[test]
    fn display_precedence() {
        assert_eq!(
            display_kind(FileStatus {
                staged:    true,
                modified:  true,
                untracked: false,
            }),
            Some(StatusKind::Staged)
        );
        assert_eq!(
            display_kind(FileStatus {
                staged:    false,
                modified:  true,
                untracked: false,
            }),
            Some(StatusKind::Modified)
        );
        assert_eq!(
            display_kind(FileStatus {
                staged:    false,
                modified:  false,
                untracked: true,
            }),
            Some(StatusKind::Untracked)
        );
        assert_eq!(display_kind(FileStatus::default()), None);
    }
}
