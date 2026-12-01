use super::*;

use super::recovery::pending_fixture;
use std::os::unix::process::ExitStatusExt;

#[test]
fn invalid_pending_oid_and_target_are_preserved() {
    for field in ["commit", "target"] {
        let f = pending_fixture();
        let path = f.local.to_str().unwrap();
        let file = f.tmp.path().join("state/repo-1.json");
        let mut state: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        if field == "commit" {
            state["hold"]["commit"] = "HEAD".into();
        } else {
            state["hold"]["target"]["upstream"] = "refs/heads/other".into();
        }
        fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
        let before = fs::read(&file).unwrap();
        let remote = git(&f.remote, &["rev-parse", "main"]);
        assert!(!f.output(&["approve", path]).status.success());
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    }
}

#[test]
fn approval_save_failure_never_pushes() {
    let f = pending_fixture();
    let state = f.tmp.path().join("state");
    let before = fs::read(state.join("repo-1.json")).unwrap();
    let remote = git(&f.remote, &["rev-parse", "main"]);
    fs::set_permissions(&state, fs::Permissions::from_mode(0o500)).unwrap();
    let out = f.output(&["approve", f.local.to_str().unwrap()]);
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read(state.join("repo-1.json")).unwrap(), before);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
}

#[test]
fn killed_before_approval_push_retries_recorded_oid() {
    let f = pending_fixture();
    let path = f.local.to_str().unwrap();
    let commit = git(&f.local, &["rev-parse", "HEAD"]);
    let remote = git(&f.remote, &["rev-parse", "main"]);
    let hook = f.local.join(".git/hooks/pre-push");
    fs::write(
        &hook,
        "#!/bin/sh\nkill -KILL $(ps -o ppid= -p $PPID)\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!f.output(&["approve", path]).status.success());
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    assert_eq!(state["hold"]["state"], "approved");
    assert_eq!(state["hold"]["commit"], commit);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    fs::remove_file(hook).unwrap();
    f.ok(&["approve", path]);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), commit);
}

#[test]
fn killed_after_approval_push_clears_without_second_push() {
    let f = pending_fixture();
    let path = f.local.to_str().unwrap();
    let commit = git(&f.local, &["rev-parse", "HEAD"]);
    let pidfile = f.tmp.path().join("gmm-pid");
    let pre = f.local.join(".git/hooks/pre-push");
    fs::write(
        &pre,
        format!(
            "#!/bin/sh\nps -o ppid= -p $PPID > '{}'\n",
            pidfile.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&pre, fs::Permissions::from_mode(0o700)).unwrap();
    let post = f.remote.join("hooks/post-receive");
    fs::write(
        &post,
        format!("#!/bin/sh\nkill -KILL $(cat '{}')\n", pidfile.display()),
    )
    .unwrap();
    fs::set_permissions(&post, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!f.output(&["approve", path]).status.success());
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), commit);
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    assert_eq!(state["hold"]["state"], "approved");
    fs::write(&pre, "#!/bin/sh\nexit 55\n").unwrap();
    f.ok(&["approve", path]);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), commit);
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    assert!(state["hold"].is_null());
}

#[test]
fn killed_after_conflict_merge_keeps_approval_requirement() {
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
    let hook = f.local.join(".git/hooks/post-commit");
    fs::write(&hook, "#!/bin/sh\nif git rev-parse -q --verify HEAD^2 >/dev/null; then kill -KILL $(ps -o ppid= -p $PPID); fi\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    let path = f.local.to_str().unwrap();
    assert_eq!(
        f.output(&["sync", path]).status.signal(),
        Some(libc::SIGKILL)
    );
    let merged = git(&f.local, &["rev-parse", "HEAD"]);
    assert_ne!(merged, remote);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD^2"]), remote);
    f.ok(&["resume", path]);
    let rows: serde_json::Value = serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
    assert_eq!(rows[0]["state"], "pending");
    assert_eq!(rows[0]["pending_commit"], merged);
    assert!(f.sync().contains("pending"));
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    f.ok(&["approve", path]);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), merged);
}

fn interrupted_clean_merge(after_commit: bool) -> (Fixture, String, String) {
    let f = Fixture::new();
    f.add(&["--auto-push", "false"]);
    f.upstream_change("remote-only", "remote\n");
    let remote = git(&f.remote, &["rev-parse", "main"]);
    fs::write(f.local.join("shared"), "local\n").unwrap();
    let (name, probe) = if after_commit {
        ("post-commit", "HEAD^2")
    } else {
        ("pre-commit", "MERGE_HEAD")
    };
    let hook = f.local.join(".git/hooks").join(name);
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\nif git rev-parse -q --verify {probe} >/dev/null; then\n  kill -KILL $(ps -o ppid= -p $PPID)\n  exit 1\nfi\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    let path = f.local.to_str().unwrap();
    assert_eq!(
        f.output(&["sync", path]).status.signal(),
        Some(libc::SIGKILL)
    );
    let head = git(&f.local, &["rev-parse", "HEAD"]);
    assert_eq!(git(&f.local, &["rev-parse", probe]), remote);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    fs::remove_file(hook).unwrap();
    (f, remote, head)
}

#[test]
fn killed_after_clean_merge_resumes_without_approval_and_next_sync_publishes() {
    let (f, remote, merged) = interrupted_clean_merge(true);
    f.ok(&["resume", f.local.to_str().unwrap()]);
    let rows: serde_json::Value = serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
    assert_eq!(rows[0]["state"], "ready");
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    f.sync();
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), merged);
}

#[test]
fn clean_merge_without_proof_or_completion_stays_held() {
    for case in [
        "legacy",
        "parent",
        "target",
        "tree",
        "token",
        "dirty",
        "unfinished",
    ] {
        let (f, remote, head) = interrupted_clean_merge(case != "unfinished");
        let state_file = f.tmp.path().join("state/repo-1.json");
        let mut state: serde_json::Value =
            serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
        let operation = &mut state["hold"]["operation"];
        match case {
            "legacy" => operation["stage"] = "merge".into(),
            "parent" => operation["incoming"] = operation["initial_head"].clone(),
            "target" => operation["target"]["upstream"] = "refs/heads/other".into(),
            "tree" => {
                fs::write(f.local.join("shared"), "different tree\n").unwrap();
                git(&f.local, &["add", "shared"]);
                git(&f.local, &["commit", "--amend", "--no-edit"]);
            }
            "token" => {
                git(&f.local, &["commit", "--amend", "-m", "different message"]);
            }
            "dirty" => fs::write(f.local.join("extra"), "new work\n").unwrap(),
            "unfinished" => {}
            _ => unreachable!(),
        }
        if matches!(case, "legacy" | "parent" | "target") {
            fs::write(&state_file, serde_json::to_vec(&state).unwrap()).unwrap();
        }
        let before = fs::read(&state_file).unwrap();
        let path = f.local.to_str().unwrap();
        if case == "legacy" {
            f.ok(&["resume", path]);
            let rows: serde_json::Value =
                serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
            assert_eq!(rows[0]["state"], "pending");
            assert_eq!(rows[0]["pending_commit"], head);
            assert!(f.sync().contains("pending"));
        } else {
            assert!(!f.output(&["resume", path]).status.success(), "{case}");
            assert_eq!(fs::read(&state_file).unwrap(), before, "{case}");
            assert!(f.sync().contains("interrupted_integration"), "{case}");
        }
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote, "{case}");
    }
}

#[test]
fn legacy_interrupted_integration_cannot_be_resumed_and_published() {
    let f = Fixture::new();
    f.add(&["--auto-push", "false"]);
    let remote = git(&f.remote, &["rev-parse", "main"]);
    git(
        &f.local,
        &["commit", "--allow-empty", "-m", "unapproved result"],
    );
    let state = f.tmp.path().join("state/repo-1.json");
    fs::write(
        &state,
        "{\"hold\":{\"state\":\"integrating\"},\"last\":null}",
    )
    .unwrap();
    let before = fs::read(&state).unwrap();
    assert!(
        !f.output(&["resume", f.local.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(fs::read(&state).unwrap(), before);
    assert!(f.sync().contains("interrupted_integration"));
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
}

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
    fs::write(f.local.join("extra"), "changed after abort\n").unwrap();
    assert!(!f.output(&["resume", path]).status.success());
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    fs::remove_file(f.local.join("extra")).unwrap();
    f.ok(&["resume", path]);
    let rows: serde_json::Value = serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
    assert_eq!(rows[0]["state"], "ready");
    assert!(rows[0]["last"].is_null());
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
}
