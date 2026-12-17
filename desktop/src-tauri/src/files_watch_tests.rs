use super::*;

#[test]
fn counts_work_files_and_the_git_state_status_reads() {
    let root = Path::new("/c/clone");
    for p in [
        "src/lib.rs",
        "a b/ü.txt",
        ".git",
        ".git/index",
        ".git/HEAD",
        ".git/refs/heads/nanosb/x",
        ".git/packed-refs",
        "sub/.git/index",
    ] {
        assert!(counts(root, &root.join(p)), "{p}");
    }
    for p in [
        ".git/objects/ab/cdef",
        ".git/logs/HEAD",
        ".git/index.lock",
        ".git/FETCH_HEAD",
        "sub/.git/objects/1",
    ] {
        assert!(!counts(root, &root.join(p)), "{p}");
    }
    // Outside the clone.
    assert!(!counts(root, Path::new("/c/other/src/lib.rs")));
    assert!(!counts(root, Path::new("/c/clone-2/x")));
}

#[test]
fn a_pane_is_reported_once_quiet_or_after_max_wait() {
    let t0 = Instant::now();
    let mut p = Pending::default();
    p.touch(1, t0);
    p.touch(2, t0);
    assert!(p.due(t0 + DEBOUNCE / 2).is_empty());
    // Pane 2 keeps changing; pane 1 went quiet.
    p.touch(2, t0 + DEBOUNCE / 2);
    assert_eq!(p.due(t0 + DEBOUNCE), vec![1]);
    // Reported panes are taken out.
    assert!(p.due(t0 + DEBOUNCE).is_empty());
    // A long burst is still reported at MAX_WAIT.
    let mut at = t0 + DEBOUNCE / 2;
    while at < t0 + MAX_WAIT {
        at += DEBOUNCE / 4;
        p.touch(2, at);
    }
    assert_eq!(p.due(t0 + MAX_WAIT), vec![2]);
}

#[test]
fn panes_follow_their_clone_and_share_one() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let (tx, _rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut w = notify::recommended_watcher(tx).unwrap();
    let mut roots = Roots::default();
    roots.sync(
        &mut w,
        &[
            (1, a.clone()),
            (2, b.clone()),
            (3, a.clone()),
            (4, dir.path().join("gone")),
        ],
    );
    let ca = a.canonicalize().unwrap();
    assert_eq!(roots.panes_for(&ca.join("f.txt")), vec![1, 3]);
    assert_eq!(
        roots.panes_for(&b.canonicalize().unwrap().join("x")),
        vec![2]
    );
    assert!(roots.panes_for(&ca.join(".git/objects/x")).is_empty());
    // Pane 2 closed: its clone is no longer watched.
    roots.sync(&mut w, &[(1, a.clone())]);
    assert!(roots
        .panes_for(&b.canonicalize().unwrap().join("x"))
        .is_empty());
    assert_eq!(roots.panes_for(&ca.join("f.txt")), vec![1]);
}

#[test]
fn a_write_in_a_watched_clone_reaches_its_pane() {
    let dir = tempfile::tempdir().unwrap();
    let clone = dir.path().join("clone");
    std::fs::create_dir_all(&clone).unwrap();
    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut w = notify::recommended_watcher(tx).unwrap();
    let mut roots = Roots::default();
    roots.sync(&mut w, &[(7, clone.clone())]);
    // FSEvents may start a moment after `watch` returns.
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(clone.join("new.rs"), "fn x() {}").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    while seen.is_empty() && Instant::now() < deadline {
        if let Ok(Ok(ev)) = rx.recv_timeout(Duration::from_millis(200)) {
            for p in &ev.paths {
                seen.extend(roots.panes_for(p));
            }
        }
    }
    assert_eq!(seen.first(), Some(&7));
}
