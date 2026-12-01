use super::*;

pub(super) fn pending_fixture() -> Fixture {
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
    fs::write(f.local.join("shared"), "local\n").unwrap();
    assert!(f.sync().contains("pending"));
    f
}

#[cfg(feature = "test-fault-injection")]
#[test]
fn pending_saved_sigkill_retains_exact_commit_without_push() {
    use std::os::unix::process::ExitStatusExt;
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
    fs::write(f.local.join("shared"), "local\n").unwrap();
    let remote = git(&f.remote, &["rev-parse", "main"]);
    let path = f.local.to_str().unwrap();
    let output = f
        .cmd()
        .env("GMM_TEST_STATE_FAULT", "pending:saved:kill")
        .args(["sync", path])
        .output()
        .unwrap();
    assert_eq!(output.status.signal(), Some(libc::SIGKILL));
    let pending = git(&f.local, &["rev-parse", "HEAD"]);
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    assert_eq!(state["hold"]["state"], "pending");
    assert_eq!(state["hold"]["commit"], pending);
    assert!(!f.output(&["resume", path]).status.success());
    assert!(f.sync().contains("pending"));
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    f.ok(&["approve", path]);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), pending);
}

#[cfg(feature = "test-fault-injection")]
#[test]
fn state_replacement_failures_gate_cli_and_remote_at_each_transition() {
    for phase in ["pending", "approved", "clear"] {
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
            f.upstream_change("shared", "remote\n");
            fs::write(f.local.join("shared"), "local\n").unwrap();
            let remote = git(&f.remote, &["rev-parse", "main"]);
            let path = f.local.to_str().unwrap();
            if phase != "pending" {
                assert!(f.sync().contains("pending"));
            }
            let action = if phase == "pending" {
                "sync"
            } else {
                "approve"
            };
            let fault = format!("{phase}:{point}:error");
            let out = f
                .cmd()
                .env("GMM_TEST_STATE_FAULT", &fault)
                .args([action, path])
                .output()
                .unwrap();
            assert!(!out.status.success(), "{fault}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("injected state failure"),
                "{fault}"
            );
            let commit = git(&f.local, &["rev-parse", "HEAD"]);
            let state: serde_json::Value =
                serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap())
                    .unwrap();
            let expected = match (phase, point) {
                ("pending", "before") => "active",
                ("pending", "after") | ("approved", "before") => "pending",
                ("approved", "after") | ("clear", "before") => "approved",
                ("clear", "after") => "none",
                _ => unreachable!(),
            };
            assert_eq!(
                state["hold"]["state"].as_str().unwrap_or("none"),
                expected,
                "{fault}"
            );
            assert_eq!(
                git(&f.remote, &["rev-parse", "main"]),
                if phase == "clear" {
                    commit.as_str()
                } else {
                    remote.as_str()
                },
                "{fault}"
            );
            if expected == "active" {
                f.ok(&["resume", path]);
            }
            if phase != "clear" {
                assert!(f.sync().contains("pending"));
                assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
            }
            if expected != "none" {
                f.ok(&["approve", path]);
            }
            assert_eq!(git(&f.remote, &["rev-parse", "main"]), commit);
        }
    }
}

#[test]
fn killed_before_and_after_merge_start_preserves_approval_barrier() {
    for after in [false, true] {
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
        f.upstream_change("shared", "remote\n");
        fs::write(f.local.join("shared"), "local\n").unwrap();
        let remote = git(&f.remote, &["rev-parse", "main"]);
        let bin = f.tmp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let real_git =
            String::from_utf8(Command::new("which").arg("git").output().unwrap().stdout).unwrap();
        let script = if after {
            format!(
                "#!/bin/sh\ncase \" $* \" in *' --no-commit '*) '{}' \"$@\"; kill -KILL $PPID; exit 1;; esac\nexec '{}' \"$@\"\n",
                real_git.trim(),
                real_git.trim()
            )
        } else {
            format!(
                "#!/bin/sh\ncase \" $* \" in *' --no-commit '*) kill -KILL $PPID; exit 1;; esac\nexec '{}' \"$@\"\n",
                real_git.trim()
            )
        };
        let wrapper = bin.join("git");
        fs::write(&wrapper, script).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        let path = f.local.to_str().unwrap();
        let output = f
            .cmd()
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .args(["sync", path])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_eq!(f.local.join(".git/MERGE_HEAD").exists(), after);
        let state: serde_json::Value =
            serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap())
                .unwrap();
        assert_eq!(state["hold"]["operation"]["stage"], "merge");
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
        if after {
            assert!(!f.output(&["resume", path]).status.success());
            git(&f.local, &["merge", "--abort"]);
        }
        f.ok(&["resume", path]);
        assert!(f.sync().contains("pending"));
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    }
}

#[test]
fn killed_while_agent_running_leaves_merge_held() {
    let f = Fixture::new();
    let script = f.tmp.path().join("kill-agent");
    fs::write(&script, "#!/bin/sh\nkill -KILL $PPID\nexit 1\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    f.add(&[
        "--agent",
        "omp",
        "--agent-bin",
        script.to_str().unwrap(),
        "--auto-push",
        "false",
    ]);
    f.upstream_change("shared", "remote\n");
    fs::write(f.local.join("shared"), "local\n").unwrap();
    let remote = git(&f.remote, &["rev-parse", "main"]);
    let path = f.local.to_str().unwrap();
    assert!(!f.output(&["sync", path]).status.success());
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    assert_eq!(state["hold"]["operation"]["stage"], "conflict");
    assert!(f.local.join(".git/MERGE_HEAD").exists());
    assert!(!f.output(&["resume", path]).status.success());
    assert!(f.sync().contains("interrupted_integration"));
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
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
    let out = f.output(&["approve", f.local.to_str().unwrap()]);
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
    f.add(&["--auto-push", "false"]);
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
        !f.output(&["resume", path]).status.success(),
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
    f.ok(&["resume", path]);
    assert!(serde_json::from_slice::<serde_json::Value>(&fs::read(state_path).unwrap()).unwrap()["hold"].is_null());
}

#[test]
fn malformed_state_is_not_overwritten_or_published() {
    for contents in ["{", "{}", "{\"hold\":{\"state\":\"unknown\"}}"] {
        let f = Fixture::new();
        f.add(&["--auto-push", "false"]);
        let remote = git(&f.remote, &["rev-parse", "main"]);
        git(&f.local, &["commit", "--allow-empty", "-m", "unapproved"]);
        let file = f.tmp.path().join("state/repo-1.json");
        fs::write(&file, contents).unwrap();
        for action in ["resume", "sync", "approve"] {
            assert!(
                !f.output(&[action, f.local.to_str().unwrap()])
                    .status
                    .success()
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), contents);
            assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
        }
    }
}

#[test]
fn diverged_remote_keeps_pending_without_push() {
    let f = pending_fixture();
    let commit = git(&f.local, &["rev-parse", "HEAD"]);
    f.upstream_change("other", "remote diverged\n");
    let remote = git(&f.remote, &["rev-parse", "main"]);
    let file = f.tmp.path().join("state/repo-1.json");
    let before = fs::read(&file).unwrap();
    assert!(
        !f.output(&["approve", f.local.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
}
