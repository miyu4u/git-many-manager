use super::*;
mod race;

fn recover(f: &Fixture, token: Option<&str>) -> Output {
    let mut args = vec!["recover-detached", path_str(&f.root), "mid/leaf"];
    if let Some(token) = token {
        args.extend(["--apply", token]);
    }
    f.cli(&args)
}

fn token(output: &Output) -> Option<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("token: ").map(str::to_owned))
}

fn preview(f: &Fixture) -> String {
    let out = recover(f, None);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    token(&out).expect("ready preview must provide a token")
}

fn detached_commit(f: &Fixture) -> String {
    git(&f.leaf, &["switch", "--detach"]);
    git(&f.leaf, &["commit", "--allow-empty", "-m", "detached work"]);
    tip(&f.leaf, "HEAD")
}

fn assert_detached(f: &Fixture, head: &str) {
    assert_eq!(tip(&f.leaf, "HEAD"), head);
    assert!(
        !isolated(&mut Command::new("git"))
            .current_dir(&f.leaf)
            .args(["symbolic-ref", "-q", "HEAD"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

fn apply(f: &Fixture, token: &str) {
    let out = recover(f, Some(token));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn nested_detached_recovery_then_sync_publishes_reachable_gitlinks() {
    let f = Fixture::new();
    let commit = detached_commit(&f);
    f.register();
    let before = f.remote_tips();
    let root = tip(&f.root, "HEAD");
    let mid = tip(&f.mid, "HEAD");
    let approval = preview(&f);
    assert_detached(&f, &commit);
    assert_eq!(f.remote_tips(), before);
    apply(&f, &approval);
    assert_eq!(tip(&f.leaf, "HEAD"), commit);
    assert_eq!(git(&f.leaf, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(
        git(&f.leaf, &["rev-parse", "--abbrev-ref", "main@{upstream}"]),
        "origin/main"
    );
    assert_eq!(f.remote_tips(), before);
    f.assert_parents_unchanged(&root, &mid);

    let reflog = git(&f.leaf, &["reflog", "show", "main"]);
    apply(&f, &approval);
    assert_eq!(git(&f.leaf, &["reflog", "show", "main"]), reflog);
    assert_eq!(tip(&f.leaf, "HEAD"), commit);
    assert_eq!(git(&f.leaf, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(f.remote_tips(), before);
    f.assert_parents_unchanged(&root, &mid);

    f.sync();
    let [published_root, published_mid, published_leaf] = f.remote_tips();
    assert_eq!(published_leaf, commit);
    assert_gitlink(&f.mid_remote, &published_mid, "leaf", &published_leaf);
    assert_gitlink(&f.root_remote, &published_root, "mid", &published_mid);
}

#[test]
fn registered_main_can_be_reattached_after_detaching_without_reregistering() {
    let f = Fixture::new();
    f.register();
    let commit = detached_commit(&f);
    let original = f.remote_tips();
    let out = recover(&f, None);
    let diagnostic = String::from_utf8_lossy(&out.stdout);
    for evidence in ["mid/leaf", &commit, &original[2]] {
        assert!(
            diagnostic.contains(evidence),
            "missing {evidence}: {diagnostic}"
        );
    }
    apply(&f, &token(&out).expect("review token"));
    assert_eq!(tip(&f.leaf, "refs/heads/main"), commit);
    assert_eq!(tip(&f.leaf, "@{upstream}"), original[2]);
    assert_eq!(f.remote_tips(), original);
}

#[test]
fn interrupted_checkout_of_registered_main_cannot_escape_into_sync() {
    let f = Fixture::new();
    f.register();
    let commit = detached_commit(&f);
    let approval = preview(&f);
    let before = f.remote_tips();
    let hooks = f.tmp.path().join("hooks");
    fs::create_dir(&hooks).unwrap();
    git(&f.leaf, &["config", "core.hooksPath", path_str(&hooks)]);
    let hook = hooks.join("post-checkout");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!recover(&f, Some(&approval)).status.success());
    assert_eq!(tip(&f.leaf, "HEAD"), before[2]);
    assert_eq!(f.status()[0]["state"], "recovering_detached");
    assert_eq!(
        checked(f.cli(&["sync", path_str(&f.root)]), &["sync"]),
        "recovering_detached"
    );
    assert_eq!(f.remote_tips(), before);
    fs::remove_file(hook).unwrap();
    apply(&f, &approval);
    assert_eq!(tip(&f.leaf, "main"), commit);
    assert_eq!(f.remote_tips(), before);
}

#[cfg(feature = "test-fault-injection")]
#[test]
fn retry_finishes_interrupted_registry_save_without_reapplying_git_changes() {
    let f = Fixture::new();
    let commit = detached_commit(&f);
    f.register();
    let file = f.tmp.path().join("state/registry.json");
    let registration = fs::read(&file).unwrap();
    let approval = preview(&f);
    let stopped = isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
        .env("GMM_TEST_STATE_FAULT", "clear:before:kill")
        .arg("--state-dir")
        .arg(f.tmp.path().join("state"))
        .args([
            "recover-detached",
            path_str(&f.root),
            "mid/leaf",
            "--apply",
            &approval,
        ])
        .output()
        .unwrap();
    assert!(!stopped.status.success());
    let updated = fs::read(&file).unwrap();
    assert_ne!(registration, updated);
    let before = f.remote_tips();
    let reflog = git(&f.leaf, &["reflog", "show", "main"]);
    // Model a process exit between the Git attachment and the registry replacement.
    fs::write(&file, registration).unwrap();
    let run = f.cli(&["sync", path_str(&f.root)]);
    assert!(checked(run, &["sync"]).contains("recovering_detached"));
    assert_eq!(f.remote_tips(), before);
    apply(&f, &approval);
    assert_eq!(fs::read(file).unwrap(), updated);
    assert_eq!(git(&f.leaf, &["reflog", "show", "main"]), reflog);
    assert_eq!(tip(&f.leaf, "HEAD"), commit);
    assert_eq!(f.remote_tips(), before);
}

#[test]
fn recovered_child_push_failure_preserves_ancestor_refs() {
    let f = Fixture::new();
    let commit = detached_commit(&f);
    f.register();
    let before = f.remote_tips();
    let root = tip(&f.root, "HEAD");
    let mid = tip(&f.mid, "HEAD");
    apply(&f, &preview(&f));
    let hook = f.leaf_remote.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    f.assert_sync_refused();
    assert_eq!(f.remote_tips(), before);
    f.assert_parents_unchanged(&root, &mid);
    assert_eq!(tip(&f.leaf, "HEAD"), commit);
    assert_gitlink(&f.mid_remote, &before[1], "leaf", &before[2]);
    assert_gitlink(&f.root_remote, &before[0], "mid", &before[1]);
}

#[test]
fn preview_apply_rejects_changed_detached_head() {
    let f = Fixture::new();
    detached_commit(&f);
    f.register();
    let before = f.remote_tips();
    let approval = preview(&f);
    git(&f.leaf, &["commit", "--allow-empty", "-m", "later work"]);
    let changed = tip(&f.leaf, "HEAD");
    let out = recover(&f, Some(&approval));
    assert!(!out.status.success());
    assert_detached(&f, &changed);
    assert_eq!(f.remote_tips(), before);
    f.assert_parents_unchanged(&before[0], &before[1]);
}

#[test]
fn remote_main_advancing_requires_new_review_before_fast_forward() {
    let f = Fixture::new();
    git(&f.leaf, &["switch", "--detach"]);
    let original = tip(&f.leaf, "HEAD");
    f.register();
    let approval = preview(&f);
    let peer = f.tmp.path().join("ahead-peer");
    clone_into(&f.leaf_remote, &peer);
    fs::write(peer.join("incoming"), "remote work\n").unwrap();
    git(&peer, &["add", "incoming"]);
    git(&peer, &["commit", "-m", "advance remote main"]);
    git(&peer, &["push"]);
    let remote = tip(&peer, "HEAD");
    let before = f.remote_tips();

    assert!(!recover(&f, Some(&approval)).status.success());
    assert_detached(&f, &original);
    apply(&f, &preview(&f));
    assert_eq!(tip(&f.leaf, "HEAD"), remote);
    assert_eq!(tip(&f.leaf, "@{upstream}"), remote);
    assert_eq!(
        fs::read_to_string(f.leaf.join("incoming")).unwrap(),
        "remote work\n"
    );
    assert_eq!(f.remote_tips(), before);
    f.assert_parents_unchanged(&before[0], &before[1]);
}

#[test]
fn staging_another_parent_gitlink_invalidates_review_without_unstaging_it() {
    let f = Fixture::new();
    let head = detached_commit(&f);
    f.register();
    let approval = preview(&f);
    git(&f.mid, &["add", "--", "leaf"]);
    let staged = git(&f.mid, &["ls-files", "--stage", "--", "leaf"]);
    assert!(staged.contains(&head));
    assert!(!recover(&f, Some(&approval)).status.success());
    assert_eq!(git(&f.mid, &["ls-files", "--stage", "--", "leaf"]), staged);
    assert_detached(&f, &head);
}

#[test]
fn recovery_rejects_dirty_worktree() {
    let f = Fixture::new();
    let head = detached_commit(&f);
    f.register();
    let before = f.remote_tips();
    fs::write(f.leaf.join("local-dirty"), "preserve\n").unwrap();
    let out = recover(&f, None);
    assert!(token(&out).is_none());
    assert_detached(&f, &head);
    assert_eq!(
        fs::read_to_string(f.leaf.join("local-dirty")).unwrap(),
        "preserve\n"
    );
    assert_eq!(f.remote_tips(), before);
}

#[test]
fn recovery_rejects_main_checked_out_in_another_worktree() {
    let f = Fixture::new();
    let head = detached_commit(&f);
    f.register();
    let before = f.remote_tips();
    let other = f.tmp.path().join("occupied");
    git(&f.leaf, &["worktree", "add", path_str(&other), "main"]);
    let occupied = tip(&other, "HEAD");
    let out = recover(&f, None);
    assert!(token(&out).is_none());
    assert_detached(&f, &head);
    assert_eq!(tip(&other, "HEAD"), occupied);
    assert_eq!(f.remote_tips(), before);
}

#[test]
fn create_missing_local_main_only_when_remote_main_is_trackable() {
    let f = Fixture::new();
    let head = detached_commit(&f);
    git(&f.leaf, &["branch", "-D", "main"]);
    f.register();
    let before = f.remote_tips();
    git(
        &f.leaf,
        &["config", "--add", "remote.origin.fetch", "^refs/heads/main"],
    );
    assert!(token(&recover(&f, None)).is_none());
    assert_detached(&f, &head);
    assert!(git(&f.leaf, &["branch", "--list", "main"]).is_empty());

    git(
        &f.leaf,
        &[
            "config",
            "--fixed-value",
            "--unset",
            "remote.origin.fetch",
            "^refs/heads/main",
        ],
    );
    apply(&f, &preview(&f));
    assert_eq!(tip(&f.leaf, "refs/heads/main"), head);
    assert_eq!(tip(&f.leaf, "@{upstream}"), before[2]);
    assert_eq!(f.remote_tips(), before);
}

#[test]
fn recovery_rejects_missing_remote_main() {
    let f = Fixture::new();
    let head = detached_commit(&f);
    f.register();
    let root = tip(&f.root, "HEAD");
    let mid = tip(&f.mid, "HEAD");
    git(&f.leaf_remote, &["update-ref", "-d", "refs/heads/main"]);
    let out = recover(&f, None);
    assert!(token(&out).is_none());
    assert_detached(&f, &head);
    assert_eq!(tip(&f.root_remote, "main"), root);
    assert_eq!(tip(&f.mid_remote, "main"), mid);
}

#[test]
fn divergent_history_requires_manual_integration_before_recovery() {
    let f = Fixture::new();
    git(&f.leaf, &["switch", "--detach"]);
    fs::write(f.leaf.join("base"), "local work\n").unwrap();
    git(&f.leaf, &["commit", "-am", "detached work"]);
    let local = tip(&f.leaf, "HEAD");
    f.register();
    let peer = f.tmp.path().join("divergent-peer");
    clone_into(&f.leaf_remote, &peer);
    fs::write(peer.join("base"), "incoming work\n").unwrap();
    git(&peer, &["commit", "-am", "remote work"]);
    git(&peer, &["push"]);
    let incoming = tip(&peer, "HEAD");
    let before = f.remote_tips();
    let out = recover(&f, None);
    assert!(token(&out).is_none());
    assert_detached(&f, &local);
    assert_eq!(f.remote_tips(), before);
    git(&f.leaf, &["fetch", "origin", "main"]);
    let conflict = isolated(&mut Command::new("git"))
        .current_dir(&f.leaf)
        .args(["merge", "--no-edit", "origin/main"])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(1));
    let unmerged = git(&f.leaf, &["ls-files", "-u"]);
    assert!(!unmerged.is_empty());
    assert!(token(&recover(&f, None)).is_none());
    assert_eq!(git(&f.leaf, &["ls-files", "-u"]), unmerged);
    assert_detached(&f, &local);
    fs::write(f.leaf.join("base"), "local and incoming work\n").unwrap();
    git(&f.leaf, &["add", "base"]);
    git(&f.leaf, &["commit", "-m", "reviewed resolution"]);
    let merged = tip(&f.leaf, "HEAD");
    assert_eq!(tip(&f.leaf, "HEAD^1"), local);
    assert_eq!(tip(&f.leaf, "HEAD^2"), incoming);
    apply(&f, &preview(&f));
    assert_eq!(tip(&f.leaf, "HEAD"), merged);
    assert_eq!(f.remote_tips(), before);
}
