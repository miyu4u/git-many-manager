use super::*;

#[cfg(feature = "test-fault-injection")]
#[test]
fn unchanged_root_state_io() {
    let f = Fixture::new();
    f.add(&[]);
    fs::write(f.local.join("ignored"), "ignored by Git\n").unwrap();
    let before = git(&f.local, &["rev-parse", "HEAD"]);
    let state = f.tmp.path().join("state");
    crate::state_io::assert_one_replacement(
        f.cmd().args(["sync", f.local.to_str().unwrap()]),
        &f.tmp.path().join("state-io"),
    );
    let entry: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("repo-1.json")).unwrap()).unwrap();
    assert!(entry["hold"].is_null());
    assert_eq!(entry["last"], "unchanged");
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), before);
}

#[test]
fn snapshot_includes_untracked_file_hidden_by_status_config() {
    let f = Fixture::new();
    f.add(&[]);
    git(&f.local, &["config", "status.showUntrackedFiles", "no"]);
    fs::write(f.local.join("new"), "new content\n").unwrap();

    f.sync();

    assert_eq!(git(&f.remote, &["show", "main:new"]), "new content");
}

#[test]
fn snapshot_recovery_rejects_missing_or_mismatched_evidence_and_dirty_tree() {
    for change in ["missing", "tree", "message", "head", "worktree"] {
        let f = Fixture::new();
        f.add(&["--auto-push", "false"]);
        let remote = git(&f.remote, &["rev-parse", "main"]);
        fs::write(f.local.join("shared"), "snapshot\n").unwrap();
        let hook = f.local.join(".git/hooks/post-commit");
        fs::write(&hook, "#!/bin/sh\nkill -KILL $(ps -o ppid= -p $PPID)\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            !f.output(&["sync", f.local.to_str().unwrap()])
                .status
                .success()
        );
        fs::remove_file(hook).unwrap();
        let file = f.tmp.path().join("state/repo-1.json");
        let mut state: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        match change {
            "missing" => {
                state["hold"]["operation"]
                    .as_object_mut()
                    .unwrap()
                    .remove("snapshot");
            }
            "tree" => state["hold"]["operation"]["snapshot"]["tree"] = remote.clone().into(),
            "message" => state["hold"]["operation"]["snapshot"]["message"] = "different".into(),
            "head" => {
                git(&f.local, &["commit", "--allow-empty", "-m", "external"]);
            }
            "worktree" => {
                fs::write(f.local.join("shared"), "changed after crash\n").unwrap();
            }
            _ => unreachable!(),
        }
        fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
        let before = fs::read(&file).unwrap();
        let head = git(&f.local, &["rev-parse", "HEAD"]);
        assert!(
            !f.output(&["resume", f.local.to_str().unwrap()])
                .status
                .success(),
            "{change}"
        );
        assert_eq!(fs::read(&file).unwrap(), before, "{change}");
        assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    }
}

#[cfg(feature = "test-fault-injection")]
#[test]
fn active_stage_replacement_failures_preserve_prior_or_next_state() {
    for phase in [
        "snapshot",
        "snapshot_prepared",
        "merge",
        "conflict",
        "fast_forward",
    ] {
        for point in ["before", "after"] {
            let f = Fixture::new();
            let agent = f.script();
            f.add(&[
                "--agent",
                "omp",
                "--agent-bin",
                agent.to_str().unwrap(),
                "--auto-push",
                "false",
            ]);
            let initial = git(&f.local, &["rev-parse", "HEAD"]);
            if phase == "conflict" || phase == "fast_forward" {
                f.upstream_change("shared", "remote\n");
            }
            let remote = git(&f.remote, &["rev-parse", "main"]);
            if phase != "fast_forward" {
                fs::write(f.local.join("shared"), "local\n").unwrap();
            }
            let setting = format!("{phase}:{point}:error");
            let out = f
                .cmd()
                .env("GMM_TEST_STATE_FAULT", &setting)
                .args(["sync", f.local.to_str().unwrap()])
                .output()
                .unwrap();
            assert!(!out.status.success(), "{setting}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("injected state failure"),
                "{setting}"
            );
            let state_path = f.tmp.path().join("state/repo-1.json");
            let state: serde_json::Value = if state_path.exists() {
                serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap()
            } else {
                serde_json::json!({"hold":null})
            };
            let expected = match (phase, point) {
                ("snapshot", "before") => "none",
                ("snapshot", "after") | ("snapshot_prepared", _) | ("merge", "before") => {
                    "snapshot"
                }
                ("merge", "after") | ("conflict", "before") | ("fast_forward", "before") => "merge",
                ("conflict", "after") => "conflict",
                ("fast_forward", "after") => "fast_forward",
                _ => unreachable!(),
            };
            assert_eq!(
                state["hold"]["operation"]["stage"]
                    .as_str()
                    .unwrap_or("none"),
                expected,
                "{setting}"
            );
            if phase == "snapshot_prepared" {
                assert_eq!(
                    state["hold"]["operation"]["snapshot"].is_object(),
                    point == "after"
                );
            }
            assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote, "{setting}");
            assert_eq!(
                f.local.join(".git/MERGE_HEAD").exists(),
                phase == "conflict",
                "{setting}"
            );
            if phase == "snapshot" || phase == "snapshot_prepared" || phase == "fast_forward" {
                assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), initial, "{setting}");
            }
        }
    }
}

#[test]
fn fast_forward_rejects_unrelated_incoming_evidence() {
    let f = Fixture::new();
    f.add(&["--auto-push", "false"]);
    let initial = git(&f.local, &["rev-parse", "HEAD"]);
    git(&f.local, &["commit", "--allow-empty", "-m", "local"]);
    let current = git(&f.local, &["rev-parse", "HEAD"]);
    f.upstream_change("remote-file", "upstream\n");
    git(&f.local, &["fetch", "origin"]);
    let incoming = git(&f.local, &["rev-parse", "origin/main"]);
    git(&f.local, &["reset", "--hard", &incoming]);
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/registry.json")).unwrap())
            .unwrap();
    let file = f.tmp.path().join("state/repo-1.json");
    let state = serde_json::json!({"hold":{"state":"active","operation":{
        "target":registry["repos"][0]["target"],"module":null,
        "initial_head":initial,"current":current,"incoming":incoming,
        "auto_push":false,"stage":"fast_forward","blocked":false
    }},"last":null});
    fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    let before = fs::read(&file).unwrap();
    assert!(
        !f.output(&["resume", f.local.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), incoming);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), incoming);
}

#[test]
fn killed_after_snapshot_commit_can_resume_with_proven_snapshot() {
    use std::os::unix::process::ExitStatusExt;
    let f = Fixture::new();
    f.add(&["--auto-push", "false"]);
    let remote = git(&f.remote, &["rev-parse", "main"]);
    fs::write(f.local.join("shared"), "snapshot only\n").unwrap();
    let hook = f.local.join(".git/hooks/post-commit");
    fs::write(&hook, "#!/bin/sh\nkill -KILL $(ps -o ppid= -p $PPID)\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    let path = f.local.to_str().unwrap();
    let out = f.output(&["sync", path]);
    assert_eq!(out.status.signal(), Some(libc::SIGKILL));
    let snapshot = git(&f.local, &["rev-parse", "HEAD"]);
    let file = f.tmp.path().join("state/repo-1.json");
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["hold"]["operation"]["stage"], "snapshot");
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    fs::remove_file(hook).unwrap();
    f.ok(&["resume", path]);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), snapshot);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    f.sync();
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), snapshot);
}
