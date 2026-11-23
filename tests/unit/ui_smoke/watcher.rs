// Unit tests for the Phase 76 file-watcher plumbing: debounce coalescing,
// `.git` relevance filtering, and `.gitignore` path filtering. These are pure
// functions so they run without a harness or a real watcher.

#[test]
fn watcher_debounce_fires_only_after_quiet_window() {
    let mut d = super::WatcherDebounce::default();
    assert!(!d.fire_if_quiet(), "nothing pending fires nothing");
    d.note_event();
    assert!(!d.fire_if_quiet(), "still inside the quiet window");
    std::thread::sleep(super::WATCHER_DEBOUNCE + std::time::Duration::from_millis(20));
    assert!(d.fire_if_quiet(), "fires after the quiet window");
    assert!(!d.fire_if_quiet(), "fires at most once per burst");
}

#[test]
fn watcher_debounce_trailing_events_extend_the_window() {
    let mut d = super::WatcherDebounce::default();
    d.note_event();
    std::thread::sleep(std::time::Duration::from_millis(150));
    d.note_event(); // still inside the 300 ms window; resets it
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        !d.fire_if_quiet(),
        "a recent event extends the quiet window"
    );
    std::thread::sleep(super::WATCHER_DEBOUNCE);
    assert!(d.fire_if_quiet(), "fires once the stream has been quiet");
}

#[test]
fn watcher_event_relevance_ignores_git_only() {
    use notify::event::{CreateKind, Event, EventKind};
    let ignore = super::WorkspaceIgnore::empty();

    let git_only = Event::new(EventKind::Create(CreateKind::File))
        .add_path(std::path::PathBuf::from(".git/index"))
        .add_path(std::path::PathBuf::from("repo/.git/HEAD"));
    assert!(
        !super::watcher_event_relevant(&git_only, &ignore),
        ".git events are internal and must not trigger scans"
    );

    let mixed = Event::new(EventKind::Create(CreateKind::File))
        .add_path(std::path::PathBuf::from(".git/index"))
        .add_path(std::path::PathBuf::from("src/main.rs"));
    assert!(
        super::watcher_event_relevant(&mixed, &ignore),
        "a source path keeps the event relevant"
    );

    let plain = Event::new(EventKind::Create(CreateKind::File))
        .add_path(std::path::PathBuf::from("Cargo.toml"));
    assert!(super::watcher_event_relevant(&plain, &ignore));
}

#[test]
fn watcher_event_relevance_ignores_root_and_nested_gitignored_paths() {
    use notify::event::{CreateKind, Event, EventKind};

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src/generated")).unwrap();
    std::fs::create_dir_all(dir.path().join("vendor/pkg")).unwrap();
    std::fs::write(dir.path().join(".gitignore"), "target/\n*.log\n").unwrap();
    std::fs::write(
        dir.path().join("src/.gitignore"),
        "generated/\n!important.rs\n",
    )
    .unwrap();
    let ignore = super::WorkspaceIgnore::new(dir.path());
    let event = |path: &str| {
        Event::new(EventKind::Create(CreateKind::File)).add_path(dir.path().join(path))
    };

    assert!(!super::watcher_event_relevant(&event("target/debug/app"), &ignore));
    assert!(!super::watcher_event_relevant(&event("build.log"), &ignore));
    assert!(!super::watcher_event_relevant(&event("src/generated/output.rs"), &ignore));
    assert!(super::watcher_event_relevant(&event("src/important.rs"), &ignore));
    assert!(super::watcher_event_relevant(&event("src/main.rs"), &ignore));
    assert!(super::watcher_event_relevant(&event("vendor/pkg/file.rs"), &ignore));
}
