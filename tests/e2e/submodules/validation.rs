use super::*;

#[test]
fn upstream_manifest_change_does_not_change_the_registered_checkout() {
    let f = Fixture::new();
    f.register();
    let before = f.remote_tips();
    let external = f.tmp.path().join("external-root");
    clone_into(&f.root_remote, &external);
    git(
        &external,
        &[
            "config",
            "-f",
            ".gitmodules",
            "submodule.mid.url",
            path_str(&f.leaf_remote),
        ],
    );
    git(&external, &["commit", "-am", "change declared module URL"]);
    git(&external, &["push"]);
    f.assert_sync_refused();
    f.assert_parents_unchanged(&before[0], &before[1]);
    assert_eq!(
        git(
            &f.root,
            &["config", "-f", ".gitmodules", "submodule.mid.url"]
        ),
        path_str(&f.mid_remote)
    );
}

#[test]
fn declared_clone_remote_must_match_the_child_fetch_remote() {
    let f = Fixture::new();
    let before = f.remote_tips();
    let wrong_remote = f.tmp.path().join("wrong-leaf.git");
    git(
        f.tmp.path(),
        &[
            "clone",
            "--bare",
            path_str(&f.leaf_remote),
            path_str(&wrong_remote),
        ],
    );
    git(
        &f.leaf,
        &["remote", "set-url", "origin", path_str(&wrong_remote)],
    );
    fs::write(f.leaf.join("private-edit"), "should stay local\n").unwrap();
    let add = f.cli(&f.add_args());
    assert!(!add.status.success());
    let error = String::from_utf8_lossy(&add.stderr);
    assert!(error.contains("fetch endpoint differs"), "{error}");
    assert!(f.status().is_empty());
    assert_eq!(f.remote_tips(), before);
    assert_eq!(tip(&wrong_remote, "main"), before[2]);
    assert_eq!(git(&f.leaf, &["status", "--porcelain"]), "?? private-edit");
}

#[test]
fn relative_gitmodules_urls_resolve_against_each_parents_remote() {
    let f = Fixture::new();
    for (parent, name) in [(&f.mid, "leaf"), (&f.root, "mid")] {
        let key = format!("submodule.{name}.url");
        let url = format!("../{name}.git");
        git(parent, &["config", "-f", ".gitmodules", &key, &url]);
        git(parent, &["add", "-A"]);
        git(parent, &["commit", "-m", "use relative submodule URL"]);
        git(parent, &["push"]);
    }
    f.register();
    fs::write(f.leaf.join("relative-url-edit"), "leaf\n").unwrap();
    f.sync();
    let [root, mid, leaf] = f.remote_tips();
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
}

#[test]
fn outgoing_history_cannot_publish_a_bad_gitlink_hidden_by_the_tip() {
    let f = Fixture::new();
    f.register();
    let before = f.remote_tips();
    let fake = format!("160000,{},leaf", "a".repeat(before[2].len()));
    git(&f.mid, &["update-index", "--cacheinfo", &fake]);
    git(&f.mid, &["commit", "-m", "invalid intermediate gitlink"]);
    git(&f.mid, &["add", "--", "leaf"]);
    git(&f.mid, &["commit", "-m", "restore valid gitlink"]);
    f.assert_sync_refused();
    assert_eq!(f.remote_tips(), before);
    assert_eq!(tip(&f.root, "HEAD"), before[0]);
}

#[test]
fn incoming_gitlink_to_an_unpublished_child_commit_is_not_applied() {
    let f = Fixture::new();
    let before = f.remote_tips();
    git(&f.leaf, &["switch", "--detach", &before[2]]);
    f.register();
    let external_leaf = f.tmp.path().join("external-leaf");
    clone_into(&f.leaf_remote, &external_leaf);
    git(
        &external_leaf,
        &["commit", "--allow-empty", "-m", "never published"],
    );
    let unpublished = tip(&external_leaf, "HEAD");
    let external_mid = f.tmp.path().join("external-mid");
    clone_into(&f.mid_remote, &external_mid);
    let bad_link = format!("160000,{unpublished},leaf");
    git(&external_mid, &["update-index", "--cacheinfo", &bad_link]);
    git(&external_mid, &["commit", "-m", "invalid gitlink"]);
    git(&external_mid, &["push"]);
    f.assert_sync_refused();
    f.assert_parents_unchanged(&before[0], &before[1]);
    assert_eq!(tip(&f.leaf, "HEAD"), before[2]);
}

#[test]
fn sync_does_not_apply_upstream_gitlink_path_addition_or_removal() {
    for adding in [true, false] {
        let f = Fixture::new();
        f.register();
        let [root_before, mid_before, leaf_before] = f.remote_tips();
        let upstream = f.tmp.path().join("mid-upstream");
        clone_into(&f.mid_remote, &upstream);
        if adding {
            add_submodule(&upstream, "another-leaf", &f.leaf_remote);
        } else {
            git(&upstream, &["rm", "--", "leaf"]);
        }
        git(&upstream, &["commit", "-m", "change submodule paths"]);
        git(&upstream, &["push"]);
        let incoming = tip(&upstream, "HEAD");
        assert_ne!(incoming, mid_before);

        f.cli(&["sync", path_str(&f.root)]);

        assert_eq!(
            f.remote_tips(),
            [root_before.clone(), incoming, leaf_before.clone()]
        );
        f.assert_parents_unchanged(&root_before, &mid_before);
        assert!(!f.mid.join("another-leaf").exists());
        assert!(f.leaf.join(".git").is_file());
        assert_eq!(tip(&f.leaf, "HEAD"), leaf_before);
    }
}

#[test]
fn local_manifest_edits_are_not_snapshotted_or_pushed() {
    for kind in ["worktree", "index", "symlink"] {
        let f = Fixture::new();
        f.register();
        let before = f.remote_tips();
        let manifest = f.root.join(".gitmodules");
        let original = fs::read(&manifest).unwrap();
        if kind == "symlink" {
            fs::remove_file(&manifest).unwrap();
            symlink(f.tmp.path().join("outside-manifest"), &manifest).unwrap();
            fs::write(f.tmp.path().join("outside-manifest"), &original).unwrap();
        } else {
            let mut modified = original.clone();
            modified.extend_from_slice(b"\n# local schema change\n");
            fs::write(&manifest, modified).unwrap();
            if kind == "index" {
                git(&f.root, &["add", ".gitmodules"]);
            }
        }
        fs::write(f.root.join("root-file"), "retain local file\n").unwrap();
        f.assert_sync_refused();
        assert_eq!(f.remote_tips(), before, "{kind}");
        assert_eq!(tip(&f.root, "HEAD"), before[0]);
        assert_eq!(
            fs::read_to_string(f.root.join("root-file")).unwrap(),
            "retain local file\n"
        );
        assert_eq!(
            git(&f.root_remote, &["show", "main:.gitmodules"]).as_bytes(),
            String::from_utf8(original).unwrap().trim().as_bytes()
        );
        if kind == "index" {
            assert_eq!(
                git(&f.root, &["diff", "--cached", "--name-only"]),
                ".gitmodules"
            );
        } else if kind == "symlink" {
            assert!(
                fs::symlink_metadata(&manifest)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
    }
}

#[test]
fn module_removed_or_replaced_with_symlink_after_registration_blocks_ancestors() {
    for symlinked in [false, true] {
        let f = Fixture::new();
        f.register();
        let before = f.remote_tips();
        git(&f.mid, &["submodule", "deinit", "--", "leaf"]);
        if symlinked {
            fs::remove_dir(&f.leaf).unwrap();
            symlink(f.tmp.path().join("leaf-seed"), &f.leaf).unwrap();
        }
        fs::write(f.root.join("not-published"), "local\n").unwrap();
        f.assert_sync_refused();
        assert_eq!(f.remote_tips(), before);
        f.assert_parents_unchanged(&before[0], &before[1]);
        assert_eq!(
            fs::read_to_string(f.root.join("not-published")).unwrap(),
            "local\n"
        );
        if symlinked {
            assert!(
                fs::symlink_metadata(&f.leaf)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        } else {
            assert!(!f.leaf.join(".git").exists());
        }
    }
}
