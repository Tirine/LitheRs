// Tests for font-file collection (`collect_font_files`) used by
// `install_fonts` when a `font_dir` is configured (73.3 L7).

use std::path::Path;

/// Create a scratch directory for a test and remove it afterwards.
fn with_scratch_dir(name: &str, f: impl FnOnce(&Path)) {
    let dir = std::env::temp_dir().join(format!("lithe-font-test-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    f(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn collect_font_files_scans_recursively_deterministically() {
    with_scratch_dir("recursive", |dir| {
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.ttf"), b"font").unwrap();
        std::fs::write(dir.join("sub/b.TTC"), b"font").unwrap();
        std::fs::write(dir.join("c.otf"), b"font").unwrap();
        std::fs::write(dir.join("note.txt"), b"not a font").unwrap();
        std::fs::write(dir.join("ignored.woff"), b"not scanned").unwrap();

        let files = super::collect_font_files(dir);
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        // Sorted by full path (deterministic), recursive, font extensions only.
        assert_eq!(names, vec!["a.ttf", "c.otf", "b.TTC"]);
    });
}

#[test]
fn collect_font_files_missing_dir_returns_empty() {
    let files = super::collect_font_files(Path::new("/nonexistent/lithe-font-dir"));
    assert!(files.is_empty());
}
