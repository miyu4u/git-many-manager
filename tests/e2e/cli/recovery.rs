use super::*;

pub(super) fn pending_fixture() -> Fixture {
    let f = Fixture::new();
    let script = f.script();
    f.add(&["--agent", "omp", "--agent-bin", script.to_str().unwrap()]);
    fs::write(f.local.join("shared"), "local\n").unwrap();
    git(&f.local, &["commit", "-am", "local snapshot"]);
    let oid = git(&f.local, &["rev-parse", "HEAD"]);
    let state = f.tmp.path().join("state");
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("registry.json")).unwrap()).unwrap();
    let record = serde_json::json!({"hold": {"state":"pending", "commit":oid, "module":null, "target":registry["repos"][0]["target"]}});
    fs::write(
        state.join("repo-1.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    f
}

#[test]
fn targetless_legacy_pending_cannot_be_bound_to_current_registration() {
    let f = pending_fixture();
    let state_path = f.tmp.path().join("state/repo-1.json");
    let mut state: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    state["hold"].as_object_mut().unwrap().remove("target");
    fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();
    let before = fs::read(&state_path).unwrap();
    let remote = git(&f.remote, &["rev-parse", "main"]);
    let pending = git(&f.local, &["rev-parse", "HEAD"]);
    let out = f.output(&["sync", f.local.to_str().unwrap()]);
    assert!(!out.status.success(), "legacy target was silently bound");
    assert_eq!(fs::read(&state_path).unwrap(), before);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), pending);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&f.ok(&["status", "--json"])).unwrap()[0]["pending_commit"],
        pending
    );
}

#[test]
fn fast_forward_recovery_refuses_changed_worktree() {
    let f = Fixture::new();
    f.add(&[]);
    let initial = git(&f.local, &["rev-parse", "HEAD"]);
    f.upstream_change("remote-file", "upstream\n");
    git(&f.local, &["fetch", "origin"]);
    let incoming = git(&f.local, &["rev-parse", "origin/main"]);
    git(&f.local, &["merge", "--ff-only", "origin/main"]);
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/registry.json")).unwrap())
            .unwrap();
    let state = serde_json::json!({"hold":{"state":"active", "operation": {
        "target":registry["repos"][0]["target"], "module":null,
        "initial_head":initial, "current":initial, "incoming":incoming,
        "auto_push":false, "stage":"fast_forward", "blocked":false
    }}, "last":null});
    let state_path = f.tmp.path().join("state/repo-1.json");
    fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();
    let before = fs::read(&state_path).unwrap();
    fs::write(f.local.join("shared"), "changed after interruption\n").unwrap();
    let path = f.local.to_str().unwrap();
    assert!(
        !f.output(&["sync", path]).status.success(),
        "dirty fast-forward hold was cleared"
    );
    assert_eq!(fs::read(&state_path).unwrap(), before);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), incoming);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), incoming);
    assert_eq!(
        fs::read_to_string(f.local.join("shared")).unwrap(),
        "changed after interruption\n"
    );
    git(&f.local, &["restore", "--", "shared"]);
    f.ok(&["sync", path]);
    assert!(serde_json::from_slice::<serde_json::Value>(&fs::read(state_path).unwrap()).unwrap()["hold"].is_null());
}

#[test]
fn malformed_state_is_not_overwritten_or_published() {
    for contents in ["{", "{}", "{\"hold\":{\"state\":\"unknown\"}}"] {
        let f = Fixture::new();
        f.add(&[]);
        let remote = git(&f.remote, &["rev-parse", "main"]);
        git(&f.local, &["commit", "--allow-empty", "-m", "unrecorded"]);
        let file = f.tmp.path().join("state/repo-1.json");
        fs::write(&file, contents).unwrap();
        assert!(
            !f.output(&["sync", f.local.to_str().unwrap()])
                .status
                .success()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), contents);
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    }
}
