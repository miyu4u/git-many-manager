use super::*;

#[test]
fn leaf_clean_merge_recovers_then_sync_publishes_child_and_parent_gitlinks() {
    use std::os::unix::process::ExitStatusExt;

    let f = Fixture::new();
    let mut args = f.add_args().to_vec();
    args.extend(["--auto-push", "false"]);
    checked(f.cli(&args), &args);
    let peer = f.tmp.path().join("clean-merge-peer");
    clone_into(&f.leaf_remote, &peer);
    fs::write(peer.join("remote-only"), "remote\n").unwrap();
    git(&peer, &["add", "remote-only"]);
    git(&peer, &["commit", "-m", "remote edit"]);
    git(&peer, &["push"]);
    let before = f.remote_tips();
    fs::write(f.leaf.join("base"), "local edit\n").unwrap();
    let hooks = PathBuf::from(git(&f.leaf, &["rev-parse", "--absolute-git-dir"])).join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-commit");
    fs::write(
        &hook,
        "#!/bin/sh\nif git rev-parse -q --verify HEAD^2 >/dev/null; then kill -KILL $(ps -o ppid= -p $PPID); fi\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        f.cli(&["sync", path_str(&f.root)]).status.signal(),
        Some(libc::SIGKILL)
    );
    let merged = tip(&f.leaf, "HEAD");
    assert_eq!(tip(&f.leaf, "HEAD^2"), before[2]);
    fs::remove_file(hook).unwrap();

    let args = ["resume", path_str(&f.root)];
    checked(f.cli(&args), &args);
    assert_eq!(f.status()[0]["state"], "ready");
    assert_eq!(f.remote_tips(), before);
    f.assert_parents_unchanged(&before[0], &before[1]);
    f.sync();
    let [root, mid, leaf] = f.remote_tips();
    assert_eq!(leaf, merged);
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
}

#[cfg(feature = "test-fault-injection")]
#[test]
fn unchanged_nested_state_io() {
    let f = Fixture::new();
    f.register();
    let before = f.remote_tips();
    let state = f.tmp.path().join("state");
    let mut command = Command::new(env!("CARGO_BIN_EXE_git-many-manager"));
    crate::state_io::assert_one_replacement(
        isolated(&mut command)
            .arg("--state-dir")
            .arg(&state)
            .args(["sync", path_str(&f.root)]),
        &f.tmp.path().join("state-io"),
    );
    let entry: Value =
        serde_json::from_slice(&fs::read(state.join("repo-1.json")).unwrap()).unwrap();
    assert!(entry["hold"].is_null());
    assert_eq!(entry["last"], "unchanged");
    assert_eq!(f.remote_tips(), before);
    assert_eq!(
        [&f.root, &f.mid, &f.leaf].map(|repo| tip(repo, "HEAD")),
        before
    );
}

#[test]
fn killed_after_leaf_snapshot_recovers_recorded_commit() {
    use std::os::unix::process::ExitStatusExt;
    let f = Fixture::new();
    let mut args = f.add_args().to_vec();
    args.extend(["--auto-push", "false"]);
    checked(f.cli(&args), &args);
    let before = f.remote_tips();
    fs::write(f.leaf.join("base"), "snapshot\n").unwrap();
    let git_dir = PathBuf::from(git(&f.leaf, &["rev-parse", "--absolute-git-dir"]));
    let hook = git_dir.join("hooks/post-commit");
    fs::write(&hook, "#!/bin/sh\nkill -KILL $(ps -o ppid= -p $PPID)\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    let out = f.cli(&["sync", path_str(&f.root)]);
    assert_eq!(out.status.signal(), Some(libc::SIGKILL));
    let commit = tip(&f.leaf, "HEAD");
    let state: Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    assert_eq!(state["hold"]["operation"]["stage"], "snapshot");
    assert_eq!(state["hold"]["operation"]["module"], "mid/leaf");
    assert_eq!(f.remote_tips(), before);
    fs::remove_file(hook).unwrap();
    checked(f.cli(&["resume", path_str(&f.root)]), &["resume"]);
    assert_eq!(f.remote_tips(), before);
    f.sync();
    let [root, mid, leaf] = f.remote_tips();
    assert_eq!(leaf, commit);
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
}

#[cfg(feature = "test-fault-injection")]
#[test]
fn leaf_active_stage_write_errors_leave_all_remotes_unchanged() {
    for phase in [
        "snapshot",
        "snapshot_prepared",
        "merge",
        "conflict",
        "fast_forward",
    ] {
        for point in ["before", "after"] {
            let f = Fixture::new();
            let agent = f.tmp.path().join("resolver-active");
            fs::write(&agent, "#!/bin/sh\nprintf 'resolved\\n' > base\n").unwrap();
            fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
            let mut args = f.add_args().to_vec();
            args.extend([
                "--agent",
                "omp",
                "--agent-bin",
                path_str(&agent),
                "--auto-push",
                "false",
            ]);
            checked(f.cli(&args), &args);
            let [root, mid, leaf] = f.remote_tips();
            let initial = tip(&f.leaf, "HEAD");
            let incoming = if phase == "conflict" || phase == "fast_forward" {
                let peer = f.tmp.path().join("active-peer");
                clone_into(&f.leaf_remote, &peer);
                fs::write(peer.join("base"), "remote\n").unwrap();
                git(&peer, &["commit", "-am", "remote"]);
                git(&peer, &["push"]);
                tip(&peer, "HEAD")
            } else {
                leaf
            };
            if phase != "fast_forward" {
                fs::write(f.leaf.join("base"), "local\n").unwrap();
            }
            let setting = format!("{phase}:{point}:error");
            let out = isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
                .arg("--state-dir")
                .arg(f.tmp.path().join("state"))
                .env("GMM_TEST_STATE_FAULT", &setting)
                .args(["sync", path_str(&f.root)])
                .output()
                .unwrap();
            assert!(!out.status.success(), "{setting}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("injected state failure"),
                "{setting}"
            );
            let file = f.tmp.path().join("state/repo-1.json");
            let state: Value = if file.exists() {
                serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
            } else {
                serde_json::json!({"hold":null})
            };
            let expected = match (phase, point) {
                ("snapshot", "before") => "none",
                ("snapshot", "after") | ("snapshot_prepared", _) | ("merge", "before") => {
                    "snapshot"
                }
                ("merge", "after") | ("conflict", "before") | ("fast_forward", "before") => "merge",
                ("conflict", "after") => "conflict",
                ("fast_forward", "after") => "fast_forward",
                _ => unreachable!(),
            };
            assert_eq!(
                state["hold"]["operation"]["stage"]
                    .as_str()
                    .unwrap_or("none"),
                expected,
                "{setting}"
            );
            if expected != "none" {
                assert_eq!(state["hold"]["operation"]["module"], "mid/leaf");
            }
            let dir = PathBuf::from(git(&f.leaf, &["rev-parse", "--absolute-git-dir"]));
            assert_eq!(dir.join("MERGE_HEAD").exists(), phase == "conflict");
            assert_eq!(
                f.remote_tips(),
                [root.clone(), mid.clone(), incoming],
                "{setting}"
            );
            f.assert_parents_unchanged(&root, &mid);
            if ["snapshot", "snapshot_prepared", "fast_forward"].contains(&phase) {
                assert_eq!(tip(&f.leaf, "HEAD"), initial);
            }
        }
    }
}
