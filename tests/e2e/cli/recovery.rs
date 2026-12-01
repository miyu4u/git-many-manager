use super::*;

#[test]
fn pending_refuses_resume_removal_and_changed_head_then_approves_exact_commit() {
    let f = Fixture::new();
    let script = f.script();
    f.add(&[
        "--agent",
        "omp",
        "--agent-bin",
        script.to_str().unwrap(),
        "--auto-push",
        "false",
    ]);
    f.upstream_change("shared", "remote\n");
    let remote = git(&f.remote, &["rev-parse", "main"]);
    fs::write(f.local.join("shared"), "local\n").unwrap();
    assert!(f.sync().contains("pending"));
    let pending = git(&f.local, &["rev-parse", "HEAD"]);
    let path = f.local.to_str().unwrap();
    for action in ["resume", "remove"] {
        assert!(!f.output(&[action, path]).status.success());
    }
    git(
        &f.local,
        &["commit", "--allow-empty", "-m", "user moved HEAD"],
    );
    let changed = git(&f.local, &["rev-parse", "HEAD"]);
    assert!(!f.output(&["approve", path]).status.success());
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), changed);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    let rows: serde_json::Value = serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
    assert_eq!(rows[0]["state"], "pending");
    assert_eq!(rows[0]["pending_commit"], pending);
    assert!(rows[0]["pending_module"].is_null());
    git(&f.local, &["reset", "--hard", &pending]);
    f.ok(&["approve", path]);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), pending);
    assert_eq!(git(&f.remote, &["show", "main:shared"]), "merged");
}

#[test]
fn blocked_merge_refuses_resume_until_manual_abort_then_allows_it() {
    let f = Fixture::new();
    f.add(&[]);
    f.upstream_change("shared", "remote\n");
    let remote = git(&f.remote, &["rev-parse", "main"]);
    fs::write(f.local.join("shared"), "local\n").unwrap();
    let path = f.local.to_str().unwrap();
    assert!(!f.output(&["sync", path]).status.success());
    let local = git(&f.local, &["rev-parse", "HEAD"]);
    assert!(f.local.join(".git/MERGE_HEAD").exists());
    assert!(!f.output(&["resume", path]).status.success());
    assert!(!f.output(&["remove", path]).status.success());
    assert!(f.ok(&["status"]).contains("\tblocked\t"));
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    git(&f.local, &["merge", "--abort"]);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(&f.local, &["show", "HEAD:shared"]), "local");
    f.ok(&["resume", path]);
    let rows: serde_json::Value = serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
    assert_eq!(rows[0]["state"], "ready");
    assert!(rows[0]["last"].is_null());
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
}
