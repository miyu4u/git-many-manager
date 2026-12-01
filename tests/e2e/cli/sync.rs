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
