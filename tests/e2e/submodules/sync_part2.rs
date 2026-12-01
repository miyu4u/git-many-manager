use super::*;

#[test]
fn killed_leaf_approval_before_and_after_push_is_idempotent() {
    for after in [false, true] {
        let f = Fixture::new();
        let script = f.tmp.path().join("resolver-approval-crash");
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
        let external = f.tmp.path().join("approval-peer");
        clone_into(&f.leaf_remote, &external);
        fs::write(external.join("base"), "remote edit\n").unwrap();
        git(&external, &["commit", "-am", "remote edit"]);
        git(&external, &["push"]);
        let incoming = tip(&external, "HEAD");
        fs::write(f.leaf.join("base"), "local edit\n").unwrap();
        f.sync();
        let pending = tip(&f.leaf, "HEAD");
        let dir = PathBuf::from(git(&f.leaf, &["rev-parse", "--absolute-git-dir"]));
        let pre = dir.join("hooks/pre-push");
        let post = f.leaf_remote.join("hooks/post-receive");
        let pid = f.tmp.path().join("approval-pid");
        let pre_script = if after {
            format!("#!/bin/sh\nps -o ppid= -p $PPID > '{}'\n", pid.display())
        } else {
            "#!/bin/sh\nkill -KILL $(ps -o ppid= -p $PPID)\nexit 1\n".into()
        };
        fs::write(&pre, pre_script).unwrap();
        fs::set_permissions(&pre, fs::Permissions::from_mode(0o700)).unwrap();
        if after {
            fs::write(
                &post,
                format!("#!/bin/sh\nkill -KILL $(cat '{}')\n", pid.display()),
            )
            .unwrap();
            fs::set_permissions(&post, fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(!f.cli(&["approve", path_str(&f.root)]).status.success());
        assert_eq!(
            f.remote_tips(),
            [
                before[0].clone(),
                before[1].clone(),
                if after { pending.clone() } else { incoming }
            ]
        );
        let row = f.status().remove(0);
        assert_eq!(row["pending_module"], "mid/leaf");
        assert_eq!(row["pending_commit"], pending);
        if after {
            fs::write(&pre, "#!/bin/sh\nexit 55\n").unwrap();
        } else {
            fs::remove_file(&pre).unwrap();
        }
        checked(f.cli(&["approve", path_str(&f.root)]), &["approve"]);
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
}

#[test]
fn sync_pushes_an_attached_leaf_then_both_ancestor_gitlinks() {
    let f = Fixture::new();
    f.register();
    let [root_before, mid_before, leaf_before] = f.remote_tips();
    fs::write(f.leaf.join("new-file"), "leaf change\n").unwrap();

    f.sync();

    let [root, mid, leaf] = f.remote_tips();
    assert_ne!(root, root_before);
    assert_ne!(mid, mid_before);
    assert_ne!(leaf, leaf_before);
    assert_eq!(
        git(&f.leaf_remote, &["show", "main:new-file"]),
        "leaf change"
    );
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
    for (repo, pushed) in [(&f.root, &root), (&f.mid, &mid), (&f.leaf, &leaf)] {
        assert_eq!(&tip(repo, "HEAD"), pushed);
        assert_eq!(git(repo, &["symbolic-ref", "HEAD"]), "refs/heads/main");
        assert_eq!(
            git(repo, &["status", "--porcelain", "--ignore-submodules=none"]),
            ""
        );
    }
    let rows = f.status();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["path"], path_str(&f.root));
    assert_eq!(rows[0]["state"], "ready");
    assert_eq!(rows[0]["submodules"], 2);
    assert!(rows[0]["pending_commit"].is_null());
    assert!(rows[0]["pending_module"].is_null());
}

#[test]
fn divergent_leaf_and_parent_changes_converge_without_an_agent() {
    let f = Fixture::new();
    let missing = f.tmp.path().join("unavailable-agent");
    let mut add = f.add_args().to_vec();
    add.extend(["--agent", "omp", "--agent-bin", path_str(&missing)]);
    checked(f.cli(&add), &add);
    fs::write(f.leaf.join("local-only"), "local leaf\n").unwrap();
    git(&f.leaf, &["add", "-A"]);
    git(&f.leaf, &["commit", "-m", "local leaf commit"]);
    git(&f.mid, &["add", "--", "leaf"]);
    git(&f.mid, &["commit", "-m", "local leaf pointer"]);

    let leaf_peer = f.tmp.path().join("leaf-peer");
    clone_into(&f.leaf_remote, &leaf_peer);
    fs::write(leaf_peer.join("remote-only"), "remote leaf\n").unwrap();
    git(&leaf_peer, &["add", "-A"]);
    git(&leaf_peer, &["commit", "-m", "remote leaf commit"]);
    git(&leaf_peer, &["push"]);
    let peer_tip = tip(&leaf_peer, "HEAD");
    let mid_peer = f.tmp.path().join("mid-peer");
    clone_into(&f.mid_remote, &mid_peer);
    let entry = format!("160000,{peer_tip},leaf");
    git(&mid_peer, &["update-index", "--cacheinfo", &entry]);
    git(&mid_peer, &["commit", "-m", "remote leaf pointer"]);
    git(&mid_peer, &["push"]);

    f.sync();
    let [root, mid, leaf] = f.remote_tips();
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_eq!(
        git(&f.leaf_remote, &["show", "main:local-only"]),
        "local leaf"
    );
    assert_eq!(
        git(&f.leaf_remote, &["show", "main:remote-only"]),
        "remote leaf"
    );
}

#[test]
fn rejected_leaf_push_leaves_both_ancestors_unchanged_until_retry() {
    let f = Fixture::new();
    f.register();
    let before = f.remote_tips();
    let hook = f.leaf_remote.join("hooks/pre-receive");
    fs::write(
        &hook,
        "#!/bin/sh\nprintf 'rejected\\n' > rejected-push\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    for repo in [&f.leaf, &f.mid, &f.root] {
        fs::write(repo.join("new-file"), "local change\n").unwrap();
    }

    f.assert_sync_refused();

    assert_eq!(
        fs::read_to_string(f.leaf_remote.join("rejected-push")).unwrap(),
        "rejected\n",
    );
    assert_eq!(f.remote_tips(), before);
    f.assert_parents_unchanged(&before[0], &before[1]);
    assert!(!f.cli(&["approve", path_str(&f.root)]).status.success());
    assert_eq!(f.remote_tips(), before);

    fs::remove_file(hook).unwrap();
    f.sync();

    let [root, mid, leaf] = f.remote_tips();
    assert_ne!(leaf, before[2]);
    assert_eq!(tip(&f.leaf, "HEAD"), leaf);
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
    for repo in [&f.leaf_remote, &f.mid_remote, &f.root_remote] {
        assert_eq!(git(repo, &["show", "main:new-file"]), "local change");
    }
}

#[test]
fn clean_detached_leaf_at_the_recorded_gitlink_does_not_block_sync() {
    let f = Fixture::new();
    let [root_before, mid_before, leaf_before] = f.remote_tips();
    git(&f.leaf, &["switch", "--detach", &leaf_before]);
    f.register();
    fs::write(f.mid.join("mid-file"), "mid change\n").unwrap();

    f.sync();

    let [root, mid, leaf] = f.remote_tips();
    assert_ne!(root, root_before);
    assert_ne!(mid, mid_before);
    assert_eq!(leaf, leaf_before);
    assert_eq!(tip(&f.leaf, "HEAD"), leaf_before);
    assert_eq!(git(&f.leaf, &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD");
    assert_eq!(git(&f.mid_remote, &["show", "main:mid-file"]), "mid change");
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
}

#[test]
fn dirty_detached_leaf_fails_closed_without_consuming_its_edits() {
    let f = Fixture::new();
    let before = f.remote_tips();
    git(&f.leaf, &["switch", "--detach", &before[2]]);
    f.register();
    let edited = f.leaf.join("base");
    fs::write(&edited, "detached edit\n").unwrap();
    fs::write(f.root.join("root-file"), "root change\n").unwrap();

    f.assert_sync_refused();

    assert_eq!(f.remote_tips(), before);
    f.assert_parents_unchanged(&before[0], &before[1]);
    assert_eq!(tip(&f.leaf, "HEAD"), before[2]);
    assert_eq!(git(&f.leaf, &["status", "--porcelain"]), " M base".trim());
    assert_eq!(fs::read_to_string(edited).unwrap(), "detached edit\n");
}

#[test]
fn uninitialized_and_symlinked_leaf_paths_are_not_synced() {
    for symlinked in [false, true] {
        let f = Fixture::new();
        let before = f.remote_tips();
        git(&f.mid, &["submodule", "deinit", "--", "leaf"]);
        let target = f.tmp.path().join("leaf-seed");
        if symlinked {
            fs::remove_dir(&f.leaf).unwrap();
            symlink(&target, &f.leaf).unwrap();
            fs::write(target.join("outside-file"), "outside\n").unwrap();
        }
        fs::write(f.root.join("root-file"), "root change\n").unwrap();

        if f.cli(&f.add_args()).status.success() {
            f.assert_sync_refused();
        } else {
            assert!(f.status().is_empty());
        }

        assert_eq!(f.remote_tips(), before, "symlinked={symlinked}");
        f.assert_parents_unchanged(&before[0], &before[1]);
        if symlinked {
            assert_eq!(fs::read_link(&f.leaf).unwrap(), target);
            assert_eq!(tip(&target, "HEAD"), before[2]);
            assert_eq!(git(&target, &["status", "--porcelain"]), "?? outside-file");
        } else {
            assert!(!f.leaf.join(".git").exists());
        }
    }
}

#[test]
fn an_upstream_pointer_advance_updates_two_clean_detached_levels() {
    let f = Fixture::new();
    let [_, old_mid, old_leaf] = f.remote_tips();
    git(&f.leaf, &["switch", "--detach", &old_leaf]);
    git(&f.mid, &["switch", "--detach", &old_mid]);
    f.register();

    let external_leaf = f.tmp.path().join("external-leaf");
    clone_into(&f.leaf_remote, &external_leaf);
    fs::write(external_leaf.join("new-from-remote"), "content\n").unwrap();
    git(&external_leaf, &["add", "-A"]);
    git(&external_leaf, &["commit", "-m", "remote leaf change"]);
    git(&external_leaf, &["push"]);
    let leaf = tip(&external_leaf, "HEAD");

    let publish_link = |remote: &Path, name: &str, child: &str| {
        let external = f.tmp.path().join(format!("external-parent-{name}"));
        clone_into(remote, &external);
        let entry = format!("160000,{child},{name}");
        git(&external, &["update-index", "--cacheinfo", &entry]);
        git(&external, &["commit", "-m", "advance gitlink"]);
        git(&external, &["push"]);
        tip(&external, "HEAD")
    };
    let mid = publish_link(&f.mid_remote, "leaf", &leaf);
    let root = publish_link(&f.root_remote, "mid", &mid);

    f.sync();
    assert_eq!(tip(&f.root, "HEAD"), root);
    assert_eq!(tip(&f.mid, "HEAD"), mid);
    assert_eq!(tip(&f.leaf, "HEAD"), leaf);
    assert_eq!(git(&f.mid, &["branch", "--show-current"]), "");
    assert_eq!(git(&f.leaf, &["branch", "--show-current"]), "");
    assert_eq!(
        fs::read_to_string(f.leaf.join("new-from-remote")).unwrap(),
        "content\n"
    );
    f.sync();
    assert_eq!(f.remote_tips(), [root, mid, leaf]);
}
