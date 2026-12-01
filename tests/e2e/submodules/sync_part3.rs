use super::*;

#[test]
fn killed_leaf_merge_recovers_exact_target_before_parent_propagation() {
    let f = Fixture::new();
    let script = f.tmp.path().join("resolver-crash");
    fs::write(&script, "#!/bin/sh\nprintf 'resolved\\n' > base\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let mut args = f.add_args().to_vec();
    args.extend([
        "--agent",
        "omp",
        "--agent-bin",
        path_str(&script),
        "--auto-push",
        "false",
    ]);
    checked(f.cli(&args), &args);
    let before = f.remote_tips();
    let external = f.tmp.path().join("crash-peer");
    clone_into(&f.leaf_remote, &external);
    fs::write(external.join("base"), "remote edit\n").unwrap();
    git(&external, &["commit", "-am", "remote edit"]);
    git(&external, &["push"]);
    let remote_leaf = tip(&external, "HEAD");
    fs::write(f.leaf.join("base"), "local edit\n").unwrap();
    let git_dir = PathBuf::from(git(&f.leaf, &["rev-parse", "--absolute-git-dir"]));
    let hook = git_dir.join("hooks/post-commit");
    fs::write(&hook, "#!/bin/sh\nif git rev-parse -q --verify HEAD^2 >/dev/null; then kill -KILL $(ps -o ppid= -p $PPID); fi\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!f.cli(&["sync", path_str(&f.root)]).status.success());
    let pending = tip(&f.leaf, "HEAD");
    assert_eq!(
        f.remote_tips(),
        [before[0].clone(), before[1].clone(), remote_leaf.clone()]
    );
    checked(f.cli(&["resume", path_str(&f.root)]), &["resume"]);
    let row = f.status().remove(0);
    assert_eq!(row["pending_module"], "mid/leaf");
    assert_eq!(row["pending_commit"], pending);
    f.sync();
    assert_eq!(
        f.remote_tips(),
        [before[0].clone(), before[1].clone(), remote_leaf]
    );
    checked(f.cli(&["approve", path_str(&f.root)]), &["approve"]);
    f.sync();
    let [root, mid, leaf] = f.remote_tips();
    assert_eq!(leaf, pending);
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
}

#[test]
fn leaf_approval_pins_the_child_commit_and_defers_ancestors() {
    let f = Fixture::new();
    let script = f.tmp.path().join("resolver");
    fs::write(
        &script,
        "#!/bin/sh\nset -eu\ntest ! -e .git\nprintf 'resolved\\n' > base\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let mut args = f.add_args().to_vec();
    args.extend([
        "--agent",
        "omp",
        "--agent-bin",
        path_str(&script),
        "--auto-push",
        "false",
    ]);
    checked(f.cli(&args), &args);
    let before = f.remote_tips();
    let external = f.tmp.path().join("external-leaf");
    clone_into(&f.leaf_remote, &external);
    fs::write(external.join("base"), "remote edit\n").unwrap();
    git(&external, &["commit", "-am", "remote edit"]);
    git(&external, &["push"]);
    let remote_leaf = tip(&external, "HEAD");
    fs::write(f.leaf.join("base"), "local edit\n").unwrap();
    f.sync();
    f.sync();
    let rows = f.status();
    let pending = tip(&f.leaf, "HEAD");
    assert_eq!(rows[0]["state"], "pending");
    assert_eq!(rows[0]["submodules"], 2);
    assert_eq!(rows[0]["pending_module"], "mid/leaf");
    assert_eq!(rows[0]["pending_commit"], pending);
    let status = checked(f.cli(&["status"]), &["status"]);
    assert_eq!(
        status,
        format!("repo-1\tpending\t1s\t{}\tpending", f.root.display())
    );
    assert_eq!(
        f.remote_tips(),
        [before[0].clone(), before[1].clone(), remote_leaf]
    );
    f.assert_parents_unchanged(&before[0], &before[1]);
    let approve = ["approve", path_str(&f.root)];
    checked(f.cli(&approve), &approve);
    assert_eq!(
        f.remote_tips(),
        [before[0].clone(), before[1].clone(), pending.clone()]
    );
    f.sync();
    let [root, mid, leaf] = f.remote_tips();
    assert_eq!(leaf, pending);
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
}
