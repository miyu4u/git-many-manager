use super::*;

#[cfg(feature = "test-fault-injection")]
#[test]
fn leaf_pending_kill_and_save_errors_preserve_child_and_parent_barriers() {
    use std::os::unix::process::ExitStatusExt;
    for (phase, point, kill) in [
        ("pending", "saved", true),
        ("pending", "before", false),
        ("pending", "after", false),
        ("approved", "before", false),
        ("approved", "after", false),
        ("clear", "before", false),
        ("clear", "after", false),
    ] {
        let f = Fixture::new();
        let agent = f.tmp.path().join("leaf-save-agent");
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
        let before = f.remote_tips();
        let external = f.tmp.path().join("leaf-save-peer");
        clone_into(&f.leaf_remote, &external);
        fs::write(external.join("base"), "remote edit\n").unwrap();
        git(&external, &["commit", "-am", "remote edit"]);
        git(&external, &["push"]);
        let incoming = tip(&external, "HEAD");
        fs::write(f.leaf.join("base"), "local edit\n").unwrap();
        if phase != "pending" {
            f.sync();
        }
        let action = if phase == "pending" {
            "sync"
        } else {
            "approve"
        };
        let setting = format!("{phase}:{point}:{}", if kill { "kill" } else { "error" });
        let out = isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
            .arg("--state-dir")
            .arg(f.tmp.path().join("state"))
            .env("GMM_TEST_STATE_FAULT", &setting)
            .args([action, path_str(&f.root)])
            .output()
            .unwrap();
        if kill {
            assert_eq!(out.status.signal(), Some(libc::SIGKILL));
        } else {
            assert!(!out.status.success(), "{setting}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("injected state failure"),
                "{setting}"
            );
        }
        let commit = tip(&f.leaf, "HEAD");
        let state: Value =
            serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap())
                .unwrap();
        let expected = match (phase, point) {
            ("pending", "before") => "active",
            ("pending", _) | ("approved", "before") => "pending",
            ("approved", "after") | ("clear", "before") => "approved",
            ("clear", "after") => "none",
            _ => unreachable!(),
        };
        assert_eq!(
            state["hold"]["state"].as_str().unwrap_or("none"),
            expected,
            "{setting}"
        );
        if expected == "active" {
            assert_eq!(state["hold"]["operation"]["module"], "mid/leaf");
        }
        if expected == "pending" || expected == "approved" {
            assert_eq!(state["hold"]["module"], "mid/leaf");
            assert_eq!(state["hold"]["commit"], commit);
        }
        assert_eq!(
            f.remote_tips(),
            [
                before[0].clone(),
                before[1].clone(),
                if phase == "clear" {
                    commit.clone()
                } else {
                    incoming.clone()
                }
            ],
            "{setting}"
        );
        f.assert_parents_unchanged(&before[0], &before[1]);
        if expected == "active" {
            checked(f.cli(&["resume", path_str(&f.root)]), &["resume"]);
        }
        if phase != "clear" {
            f.sync();
            assert_eq!(
                f.remote_tips(),
                [before[0].clone(), before[1].clone(), incoming]
            );
        }
        if expected != "none" {
            checked(f.cli(&["approve", path_str(&f.root)]), &["approve"]);
        }
        assert_eq!(
            f.remote_tips(),
            [before[0].clone(), before[1].clone(), commit.clone()]
        );
        f.sync();
        let [root, mid, leaf] = f.remote_tips();
        assert_eq!(leaf, commit);
        assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
        assert_gitlink(&f.root_remote, &root, "mid", &mid);
    }
}

#[test]
fn killed_leaf_at_merge_start_and_agent_keeps_ancestors_unpublished() {
    use std::os::unix::process::ExitStatusExt;
    for point in ["before", "after", "agent"] {
        let f = Fixture::new();
        let agent = f.tmp.path().join("leaf-crash-agent");
        let resolver = "#!/bin/sh\nprintf 'resolved\\n' > base\n";
        fs::write(
            &agent,
            if point == "agent" {
                "#!/bin/sh\nkill -KILL $PPID\nexit 1\n"
            } else {
                resolver
            },
        )
        .unwrap();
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
        let before = f.remote_tips();
        let external = f.tmp.path().join("leaf-merge-peer");
        clone_into(&f.leaf_remote, &external);
        fs::write(external.join("base"), "remote edit\n").unwrap();
        git(&external, &["commit", "-am", "remote edit"]);
        git(&external, &["push"]);
        let incoming = tip(&external, "HEAD");
        fs::write(f.leaf.join("base"), "local edit\n").unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_git-many-manager"));
        isolated(&mut command)
            .arg("--state-dir")
            .arg(f.tmp.path().join("state"));
        if point != "agent" {
            let bin = f.tmp.path().join("bin");
            fs::create_dir(&bin).unwrap();
            let real = String::from_utf8(Command::new("which").arg("git").output().unwrap().stdout)
                .unwrap();
            let script = if point == "before" {
                format!(
                    "#!/bin/sh\ncase \" $* \" in *' --no-commit '*) kill -KILL $PPID; exit 1;; esac\nexec '{}' \"$@\"\n",
                    real.trim()
                )
            } else {
                format!(
                    "#!/bin/sh\ncase \" $* \" in *' --no-commit '*) '{}' \"$@\"; kill -KILL $PPID; exit 1;; esac\nexec '{}' \"$@\"\n",
                    real.trim(),
                    real.trim()
                )
            };
            let wrapper = bin.join("git");
            fs::write(&wrapper, script).unwrap();
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
            command.env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            );
        }
        let out = command.args(["sync", path_str(&f.root)]).output().unwrap();
        assert_eq!(out.status.signal(), Some(libc::SIGKILL), "{point}");
        let state: Value =
            serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap())
                .unwrap();
        assert_eq!(state["hold"]["operation"]["module"], "mid/leaf");
        assert_eq!(
            state["hold"]["operation"]["stage"],
            if point == "agent" {
                "conflict"
            } else {
                "merge"
            }
        );
        let git_dir = PathBuf::from(git(&f.leaf, &["rev-parse", "--absolute-git-dir"]));
        assert_eq!(git_dir.join("MERGE_HEAD").exists(), point != "before");
        assert_eq!(
            f.remote_tips(),
            [before[0].clone(), before[1].clone(), incoming.clone()]
        );
        f.assert_parents_unchanged(&before[0], &before[1]);
        if point != "before" {
            assert!(!f.cli(&["resume", path_str(&f.root)]).status.success());
            git(&f.leaf, &["merge", "--abort"]);
        }
        checked(f.cli(&["resume", path_str(&f.root)]), &["resume"]);
        fs::write(&agent, resolver).unwrap();
        f.sync();
        let row = f.status().remove(0);
        assert_eq!(row["state"], "pending");
        assert_eq!(row["pending_module"], "mid/leaf");
        assert_eq!(row["pending_commit"], tip(&f.leaf, "HEAD"));
        assert_eq!(
            f.remote_tips(),
            [before[0].clone(), before[1].clone(), incoming]
        );
        f.assert_parents_unchanged(&before[0], &before[1]);
    }
}

#[test]
fn leaf_legacy_and_corrupt_holds_never_publish_or_change_parent_gitlinks() {
    for kind in ["integrating", "blocked", "corrupt", "invalid_module"] {
        let f = Fixture::new();
        f.register();
        let before = f.remote_tips();
        git(
            &f.leaf,
            &["commit", "--allow-empty", "-m", "unapproved leaf"],
        );
        let head = tip(&f.leaf, "HEAD");
        let state = f.tmp.path().join("state/repo-1.json");
        let content = match kind {
            "integrating" => "{\"hold\":{\"state\":\"integrating\"},\"last\":null}".to_string(),
            "blocked" => "{\"hold\":{\"state\":\"blocked\"},\"last\":null}".to_string(),
            "corrupt" => "{".to_string(),
            _ => format!(
                "{{\"hold\":{{\"state\":\"pending\",\"commit\":\"{head}\",\"module\":\"../outside\"}},\"last\":null}}"
            ),
        };
        fs::write(&state, &content).unwrap();
        for action in ["resume", "sync", "approve"] {
            let output = f.cli(&[action, path_str(&f.root)]);
            if action != "sync" || kind == "corrupt" {
                assert!(!output.status.success(), "{kind} {action}");
            }
            assert_eq!(
                fs::read_to_string(&state).unwrap(),
                content,
                "{kind} {action}"
            );
            assert_eq!(f.remote_tips(), before, "{kind} {action}");
            assert_eq!(tip(&f.leaf, "HEAD"), head);
            f.assert_parents_unchanged(&before[0], &before[1]);
        }
    }
}
