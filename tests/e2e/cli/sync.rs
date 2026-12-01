use super::*;

#[test]
fn ordinary_changes_push_even_when_automatic_conflict_push_is_disabled() {
    let f = Fixture::new();
    f.add(&["--auto-push", "false"]);
    fs::write(f.local.join("ordinary"), "published\n").unwrap();
    f.sync();
    assert_eq!(git(&f.remote, &["show", "main:ordinary"]), "published");
    assert_eq!(
        git(&f.local, &["rev-parse", "HEAD"]),
        git(&f.remote, &["rev-parse", "main"])
    );
}

#[test]
fn daemon_retries_rejected_ordinary_push_against_latest_upstream() {
    for diverged in [false, true] {
        let f = Fixture::new();
        f.add(&["--auto-push", "false"]);
        fs::write(
            f.tmp.path().join("state/config.json"),
            r#"{"scheduler":{"initial_spread_secs":0,"jitter_enabled":false,"backoff_initial_secs":1,"backoff_max_secs":1}}"#,
        )
        .unwrap();
        if diverged {
            f.upstream_change("first-upstream", "diverged\n");
        }
        let before = git(&f.remote, &["rev-parse", "main"]);
        let hook = reject_push(&f);
        fs::write(f.local.join("ordinary"), "published\n").unwrap();
        let daemon = f.daemon();
        wait_until(|| {
            fs::read_to_string(f.tmp.path().join("state/operations.jsonl"))
                .is_ok_and(|log| log.contains("repo-1: retry scheduled in 1s"))
        });
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), before);

        // The local hook does not affect the peer, which advances upstream before retry.
        f.upstream_change("latest", "new upstream\n");
        let latest = git(&f.remote, &["rev-parse", "main"]);
        fs::remove_file(hook).unwrap();
        wait_until(|| git(&f.remote, &["rev-parse", "main"]) != latest);
        daemon.stop();
        daemon.wait_success();

        assert_eq!(git(&f.remote, &["show", "main:ordinary"]), "published");
        assert_eq!(git(&f.remote, &["show", "main:latest"]), "new upstream");
        git(&f.remote, &["merge-base", "--is-ancestor", &latest, "main"]);
    }
}

#[test]
fn rejected_approval_push_stays_held_until_approval_is_retried() {
    let f = recovery::pending_fixture();
    let before = git(&f.remote, &["rev-parse", "main"]);
    let pending = git(&f.local, &["rev-parse", "HEAD"]);
    let hook = reject_push(&f);
    let args = ["approve", f.local.to_str().unwrap()];
    let failed = f.output(&args);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("push: Git failed"));
    fs::remove_file(hook).unwrap();

    assert!(f.sync().contains("pending"));
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), before);
    f.ok(&args);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), pending);
}

fn reject_push(f: &Fixture) -> PathBuf {
    let hook = f.local.join(".git/hooks/pre-push");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    hook
}

#[test]
fn sync_overrides_commit_and_push_signing_without_prompting() {
    let f = Fixture::new();
    git(&f.local, &["config", "commit.gpgSign", "true"]);
    git(&f.local, &["config", "gpg.program", "/nonexistent/gpg"]);
    git(&f.local, &["config", "push.gpgSign", "true"]);
    let head = git(&f.local, &["rev-parse", "HEAD"]);
    let commit = isolated(&mut Command::new("git"))
        .current_dir(&f.local)
        .args(["commit", "--allow-empty", "-m", "must require signing"])
        .output()
        .unwrap();
    assert!(!commit.status.success());
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), head);
    let push = isolated(&mut Command::new("git"))
        .current_dir(&f.local)
        .args(["push", "origin", "HEAD:refs/heads/signing-probe"])
        .output()
        .unwrap();
    assert!(!push.status.success());
    assert!(
        !git(
            &f.remote,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/signing-probe"
            ]
        )
        .contains("signing-probe")
    );
    f.add(&[]);
    fs::write(f.local.join("signed-settings"), "snapshot\n").unwrap();
    f.sync();
    assert_eq!(
        git(&f.remote, &["show", "main:signed-settings"]),
        "snapshot"
    );
    assert_eq!(
        git(&f.local, &["rev-parse", "HEAD"]),
        git(&f.remote, &["rev-parse", "main"])
    );
    assert!(!git(&f.local, &["cat-file", "-p", "HEAD"]).contains("\ngpgsig "));
}
