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

/// Paths staged in the index, sorted for deterministic display.
pub fn staged_paths(status: &GitStatus) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = status
        .entries
        .iter()
        .filter(|(_, s)| s.staged)
        .map(|(p, _)| p.clone())
        .collect();
    paths.sort();
    paths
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

/// Argument vector for the single batched `git diff HEAD -- <paths...>`
/// invocation used by [`worktree_diffs`] (R15). Paths are sorted so repeated
/// scans produce byte-identical output.
pub fn worktree_diff_args(paths: &[&PathBuf]) -> Vec<std::ffi::OsString> {
    let mut paths = paths.to_vec();
    paths.sort();
    let mut args = vec![
        std::ffi::OsString::from("diff"),
        std::ffi::OsString::from("--no-ext-diff"),
        std::ffi::OsString::from("--unified=3"),
        std::ffi::OsString::from("HEAD"),
        std::ffi::OsString::from("--"),
    ];
    args.extend(paths.into_iter().map(|p| p.as_os_str().to_os_string()));
    args
}

/// Collect unified diffs for every tracked file with staged or unstaged
/// changes. Reuses `worktree_status` to find which paths to diff, then runs a
/// single `git diff HEAD -- <paths...>` and splits the combined output per
/// file. Degrades to an empty list when `git` is unavailable, the workspace is
/// not a repository, or there is no HEAD commit yet; untracked files have no
/// diff against HEAD and are skipped.
pub fn worktree_diffs(workspace_root: &Path) -> Vec<FileDiff> {
    let status = worktree_status(workspace_root);
    if !status.is_repo {
        return Vec::new();
    }

    let paths: Vec<&PathBuf> = status
        .entries
        .iter()
        .filter(|(_, s)| s.staged || s.modified)
        .map(|(p, _)| p)
        .collect();
    if paths.is_empty() {
        return Vec::new();
    }

    let output = match std::process::Command::new("git")
        .arg("-C")
        .arg(workspace_root)
        .args(worktree_diff_args(&paths))
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    parse_diff_sections(&text)
}

/// Split combined `git diff HEAD -- <paths>` output into per-file diffs. Each
/// file section begins with a `diff --git` header line; the destination path
/// is taken from the `b/...` argument of that header.
pub fn parse_diff_sections(text: &str) -> Vec<FileDiff> {
    let mut out: Vec<FileDiff> = Vec::new();
    let mut current: Option<String> = None;
    let mut buf = String::new();
    for line in text.lines() {
        if line.starts_with("diff --git ") {
            if let Some(path) = current.take() {
                if !buf.trim().is_empty() {
                    out.push(FileDiff {
                        path: PathBuf::from(path),
                        diff: std::mem::take(&mut buf),
                    });
                } else {
                    buf.clear();
                }
            }
            let path = line.split_whitespace().nth(3).unwrap_or("");
            let path = path.strip_prefix("b/").unwrap_or(path);
            current = Some(path.to_string());
        } else if current.is_some() {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if let Some(path) = current
        && !buf.trim().is_empty()
    {
        out.push(FileDiff {
            path: PathBuf::from(path),
            diff: buf,
        });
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
    fn parse_diff_sections_splits_multiple_files() {
        let text = "\
diff --git a/a.rs b/a.rs\nindex 111..222 100644\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 \
                    @@\n-old\n+new\ndiff --git a/b.rs b/b.rs\nindex 333..444 100644\n--- \
                    a/b.rs\n+++ b/b.rs\n@@ -5 +5 @@\n-x\n+y\n";
        let diffs = parse_diff_sections(text);
        assert_eq!(diffs.len(), 2);
        assert_eq!(diffs[0].path, PathBuf::from("a.rs"));
        assert!(diffs[0].diff.contains("+new"));
        assert_eq!(diffs[1].path, PathBuf::from("b.rs"));
        assert!(diffs[1].diff.contains("+y"));
    }

    #[test]
    fn parse_diff_sections_empty_input() {
        assert!(parse_diff_sections("").is_empty());
    }

    #[test]
    fn parse_diff_sections_skips_empty_sections() {
        // A `diff --git` header with no hunks produces no entry.
        assert!(parse_diff_sections("diff --git a/x.rs b/x.rs\n").is_empty());
    }

    #[test]
    fn worktree_diff_args_batches_all_paths_after_one_separator() {
        // R15: the batched diff invocation uses exactly one `--` separator
        // with every changed path after it, sorted for deterministic output.
        let z = PathBuf::from("z.rs");
        let a = PathBuf::from("a.rs");
        let args = worktree_diff_args(&[&z, &a]);
        let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args.len(), 7);
        assert_eq!(
            &args[..5],
            &["diff", "--no-ext-diff", "--unified=3", "HEAD", "--"]
        );
        assert_eq!(args.iter().filter(|a| **a == "--").count(), 1);
        assert_eq!(&args[5..], &["a.rs", "z.rs"]);
    }

    fn run_git(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn worktree_diffs_single_batched_scan_is_deterministic() {
        // R15: one batched scan covers every modified tracked file and repeat
        // scans produce byte-identical output in sorted path order.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run_git(root, &["init", "-q"]);
        run_git(
            root,
            &[
                "-c",
                "user.email=lithe-test@example.com",
                "-c",
                "user.name=lithe-test",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        for (name, body) in [("b.rs", "one\n"), ("a.rs", "one\n"), ("c.rs", "one\n")] {
            std::fs::write(root.join(name), body).unwrap();
        }
        run_git(root, &["add", "."]);
        run_git(
            root,
            &[
                "-c",
                "user.email=lithe-test@example.com",
                "-c",
                "user.name=lithe-test",
                "commit",
                "-m",
                "content",
            ],
        );
        for name in ["a.rs", "b.rs", "c.rs"] {
            std::fs::write(root.join(name), "two\n").unwrap();
        }

        let first = worktree_diffs(root);
        let second = worktree_diffs(root);
        assert_eq!(first, second, "repeat scans produce identical output");
        assert_eq!(
            first.len(),
            3,
            "one batched scan covers every modified file"
        );
        let paths: Vec<&str> = first.iter().map(|d| d.path.to_str().unwrap()).collect();
        assert_eq!(
            paths,
            ["a.rs", "b.rs", "c.rs"],
            "sorted, deterministic order"
        );
        assert!(first.iter().all(|d| d.diff.contains("+two")));
    }

    #[test]
    fn staged_paths_returns_sorted_staged_only() {
        let status = GitStatus {
            is_repo: true,
            entries: [
                (
                    PathBuf::from("b.rs"),
                    FileStatus {
                        staged:    true,
                        modified:  false,
                        untracked: false,
                    },
                ),
                (
                    PathBuf::from("a.rs"),
                    FileStatus {
                        staged:    true,
                        modified:  true,
                        untracked: false,
                    },
                ),
                (
                    PathBuf::from("c.rs"),
                    FileStatus {
                        staged:    false,
                        modified:  true,
                        untracked: false,
                    },
                ),
            ]
            .into_iter()
            .collect(),
        };
        assert_eq!(
            staged_paths(&status),
            [PathBuf::from("a.rs"), PathBuf::from("b.rs")]
        );
    }

    #[test]
    fn staged_paths_empty_when_nothing_staged() {
        let status = GitStatus {
            is_repo: true,
            entries: [(
                PathBuf::from("c.rs"),
                FileStatus {
                    staged:    false,
                    modified:  true,
                    untracked: false,
                },
            )]
            .into_iter()
            .collect(),
        };
        assert!(staged_paths(&status).is_empty());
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
