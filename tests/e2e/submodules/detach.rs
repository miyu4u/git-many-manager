use super::*;
mod automation;
mod race;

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
#[test]
fn registered_main_can_be_reattached_after_detaching_without_reregistering() {
    let f = Fixture::new();
    f.register();
    let commit = detached_commit(&f);
    checked(recover_now(&f), &["recover-detached"]);
    assert_eq!(tip(&f.leaf, "refs/heads/main"), commit);
    assert_eq!(tip(&f.leaf, "@{upstream}"), commit);
    assert_eq!(f.remote_tips()[2], commit);
}

#[test]
fn interrupted_checkout_of_registered_main_cannot_escape_into_sync() {
    let f = Fixture::new();
    f.register();
    let commit = detached_commit(&f);
    let before = f.remote_tips();
    let hooks = f.tmp.path().join("hooks");
    fs::create_dir(&hooks).unwrap();
    git(&f.leaf, &["config", "core.hooksPath", path_str(&hooks)]);
    let hook = hooks.join("post-checkout");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!recover_now(&f).status.success());
    assert_eq!(tip(&f.leaf, "HEAD"), before[2]);
    assert_eq!(f.status()[0]["state"], "recovering_detached");
    assert_eq!(
        checked(f.cli(&["sync", path_str(&f.root)]), &["sync"]),
        "recovering_detached"
    );
    assert_eq!(f.remote_tips(), before);
    fs::remove_file(hook).unwrap();
    checked(recover_now(&f), &["recover-detached"]);
    assert_eq!(tip(&f.leaf, "main"), commit);
    assert_eq!(f.remote_tips()[2], commit);
}

#[cfg(feature = "test-fault-injection")]
#[test]
fn retry_finishes_interrupted_registry_save_without_reapplying_git_changes() {
    let f = Fixture::new();
    let commit = detached_commit(&f);
    f.register();
    let file = f.tmp.path().join("state/registry.json");
    let registration = fs::read(&file).unwrap();
    let stopped = isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
        .env("GMM_TEST_STATE_FAULT", "clear:before:kill")
        .arg("--state-dir")
        .arg(f.tmp.path().join("state"))
        .args(["recover-detached", path_str(&f.root), "mid/leaf"])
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
    checked(recover_now(&f), &["recover-detached"]);
    assert_eq!(fs::read(file).unwrap(), updated);
    assert_eq!(git(&f.leaf, &["reflog", "show", "main"]), reflog);
    assert_eq!(tip(&f.leaf, "HEAD"), commit);
    assert_eq!(f.remote_tips()[2], commit);
}

#[test]
fn recovery_retains_a_staged_parent_gitlink() {
    let f = Fixture::new();
    let head = detached_commit(&f);
    f.register();
    git(&f.mid, &["add", "--", "leaf"]);
    let staged = git(&f.mid, &["ls-files", "--stage", "--", "leaf"]);
    assert!(staged.contains(&head));
    assert!(!recover_now(&f).status.success());
    assert_eq!(git(&f.mid, &["ls-files", "--stage", "--", "leaf"]), staged);
    assert_detached(&f, &head);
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
    let out = recover_now(&f);
    assert!(!out.status.success());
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
    git(
        &f.leaf,
        &["config", "--add", "remote.origin.fetch", "^refs/heads/main"],
    );
    assert!(!recover_now(&f).status.success());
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
    checked(recover_now(&f), &["recover-detached"]);
    assert_eq!(tip(&f.leaf, "refs/heads/main"), head);
    assert_eq!(tip(&f.leaf, "@{upstream}"), head);
    assert_eq!(f.remote_tips()[2], head);
}

#[test]
fn recovery_rejects_missing_remote_main() {
    let f = Fixture::new();
    let head = detached_commit(&f);
    f.register();
    let root = tip(&f.root, "HEAD");
    let mid = tip(&f.mid, "HEAD");
    git(&f.leaf_remote, &["update-ref", "-d", "refs/heads/main"]);
    let out = recover_now(&f);
    assert!(!out.status.success());
    assert_detached(&f, &head);
    assert_eq!(tip(&f.root_remote, "main"), root);
    assert_eq!(tip(&f.mid_remote, "main"), mid);
}

fn recover_now(f: &Fixture) -> Output {
    f.cli(&["recover-detached", path_str(&f.root), "mid/leaf"])
}
