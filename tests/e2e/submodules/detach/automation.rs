use super::*;

fn recover(f: &Fixture, inspect: bool) -> Output {
    let mut args = vec!["recover-detached", path_str(&f.root), "mid/leaf"];
    if inspect {
        args.push("--inspect");
    }
    f.cli(&args)
}

fn register_agent(f: &Fixture) {
    let agent = f.tmp.path().join("resolve-conflict");
    fs::write(
        &agent,
        "#!/bin/sh\nprintf 'resolved by fixture agent\\n' > base\n",
    )
    .unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    checked(
        f.cli(&[
            "add",
            path_str(&f.root),
            "--interval",
            "1",
            "--agent",
            "hermes",
            "--agent-bin",
            path_str(&agent),
            "--auto-push",
            "false",
        ]),
        &["add"],
    );
}

fn remote_conflict(f: &Fixture) -> String {
    let peer = f.tmp.path().join("leaf-peer");
    clone_into(&f.leaf_remote, &peer);
    fs::write(peer.join("base"), "remote edit\n").unwrap();
    git(&peer, &["commit", "-am", "remote conflict"]);
    git(&peer, &["push", "origin", "main"]);
    tip(&peer, "HEAD")
}

fn assert_published(f: &Fixture) -> String {
    let [root, mid, leaf] = f.remote_tips();
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
    assert!(git(&f.leaf, &["status", "--porcelain"]).is_empty());
    leaf
}

#[test]
fn inspection_preserves_detached_checkout_then_command_publishes_nested_gitlinks() {
    let f = Fixture::new();
    let commit = detached_commit(&f);
    f.register();
    let before = f.remote_tips();
    assert!(
        checked(recover(&f, true), &["recover-detached", "--inspect"])
            .contains("attach detached work")
    );
    assert_detached(&f, &commit);
    assert_eq!(f.remote_tips(), before);
    checked(recover(&f, false), &["recover-detached"]);
    assert_eq!(assert_published(&f), commit);
}

#[test]
fn failed_child_push_keeps_ancestor_refs_at_their_original_commits() {
    let f = Fixture::new();
    detached_commit(&f);
    f.register();
    let before = f.remote_tips();
    let hook = f.leaf_remote.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!recover(&f, false).status.success());
    assert_eq!(f.remote_tips(), before);
    f.assert_parents_unchanged(&before[0], &before[1]);
}

#[test]
fn dirty_detached_conflict_is_resolved_and_published() {
    let f = Fixture::new();
    let detached = detached_commit(&f);
    register_agent(&f);
    let upstream = remote_conflict(&f);
    fs::write(f.leaf.join("base"), "detached edit\n").unwrap();
    fs::write(f.leaf.join("new-file"), "untracked local work\n").unwrap();
    checked(recover(&f, false), &["recover-detached"]);
    assert_published(&f);
    assert_eq!(
        git(&f.leaf_remote, &["show", "main:base"]),
        "resolved by fixture agent"
    );
    git(
        &f.leaf_remote,
        &["merge-base", "--is-ancestor", &detached, "main"],
    );
    git(
        &f.leaf_remote,
        &["merge-base", "--is-ancestor", &upstream, "main"],
    );
    assert_eq!(
        git(&f.leaf_remote, &["show", "main:new-file"]),
        "untracked local work"
    );
}

#[test]
fn conflicted_rebase_is_continued_and_published() {
    let f = Fixture::new();
    register_agent(&f);
    fs::write(f.leaf.join("base"), "rebase edit\n").unwrap();
    git(&f.leaf, &["commit", "-am", "local conflict"]);
    let remote = remote_conflict(&f);
    git(&f.leaf, &["fetch", "origin", "main"]);
    let rebase = isolated(&mut Command::new("git"))
        .current_dir(&f.leaf)
        .args(["rebase", "origin/main"])
        .output()
        .unwrap();
    assert!(!rebase.status.success());
    assert!(!git(&f.leaf, &["ls-files", "-u"]).is_empty());
    checked(recover(&f, false), &["recover-detached"]);
    assert_published(&f);
    assert_eq!(
        git(&f.leaf_remote, &["show", "main:base"]),
        "resolved by fixture agent"
    );
    git(
        &f.leaf_remote,
        &["merge-base", "--is-ancestor", &remote, "main"],
    );
}
#[test]
fn temporary_push_rejection_is_retried_during_recovery() {
    let f = Fixture::new();
    let commit = detached_commit(&f);
    f.register();
    let hook = f.leaf_remote.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nif [ ! -e hooks/push-attempted ]; then\n  : > hooks/push-attempted\n  exit 1\nfi\nexit 0\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    checked(recover(&f, false), &["recover-detached"]);
    assert!(f.leaf_remote.join("hooks/push-attempted").exists());
    assert_eq!(assert_published(&f), commit);
}
