use super::recovery::pending_fixture;
use super::*;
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
        assert!(!f.output(&["sync", path]).status.success());
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    }
}

#[test]
fn publication_save_failure_never_pushes() {
    let f = pending_fixture();
    let state = f.tmp.path().join("state");
    let before = fs::read(state.join("repo-1.json")).unwrap();
    let remote = git(&f.remote, &["rev-parse", "main"]);
    fs::set_permissions(&state, fs::Permissions::from_mode(0o500)).unwrap();
    let out = f.output(&["sync", f.local.to_str().unwrap()]);
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read(state.join("repo-1.json")).unwrap(), before);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
}

#[test]
fn killed_before_publication_retries_recorded_oid() {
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
    assert!(!f.output(&["sync", path]).status.success());
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    assert_eq!(state["hold"]["state"], "publishing");
    assert_eq!(state["hold"]["commit"], commit);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    fs::remove_file(hook).unwrap();
    f.ok(&["sync", path]);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), commit);
}

#[test]
fn killed_after_publication_clears_without_second_push() {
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
    assert!(!f.output(&["sync", path]).status.success());
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), commit);
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    assert_eq!(state["hold"]["state"], "publishing");
    fs::write(&pre, "#!/bin/sh\nexit 55\n").unwrap();
    f.ok(&["sync", path]);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), commit);
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    assert!(state["hold"].is_null());
}

fn interrupted_clean_merge(after_commit: bool) -> (Fixture, String, String) {
    let f = Fixture::new();
    f.add(&[]);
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
fn completed_clean_merge_publishes_after_restart() {
    let (f, _, merged) = interrupted_clean_merge(true);
    f.ok(&["sync", f.local.to_str().unwrap()]);
    let rows: serde_json::Value = serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
    assert_eq!(rows[0]["state"], "ready");
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), merged);
}

#[test]
fn legacy_interrupted_integration_cannot_be_resumed_and_published() {
    let f = Fixture::new();
    f.add(&[]);
    let remote = git(&f.remote, &["rev-parse", "main"]);
    git(
        &f.local,
        &["commit", "--allow-empty", "-m", "unrecorded result"],
    );
    let state = f.tmp.path().join("state/repo-1.json");
    fs::write(
        &state,
        "{\"hold\":{\"state\":\"integrating\"},\"last\":null}",
    )
    .unwrap();
    let before = fs::read(&state).unwrap();
    assert!(
        !f.output(&["sync", f.local.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(fs::read(&state).unwrap(), before);
    assert!(f.ok(&["status"]).contains("interrupted_integration"));
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
}
