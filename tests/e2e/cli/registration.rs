use super::*;

#[test]
fn intervals_upstream_and_remove_preserve_worktree_and_registry() {
    let f = Fixture::new();
    let path = f.local.to_str().unwrap();
    for interval in ["0", "31536001"] {
        assert!(
            !f.output(&["add", path, "--interval", interval])
                .status
                .success()
        );
        assert_eq!(f.ok(&["status", "--json"]).trim(), "[]");
    }
    git(&f.local, &["branch", "--unset-upstream"]);
    assert!(!f.output(&["add", path, "--interval", "1"]).status.success());
    assert_eq!(f.ok(&["status", "--json"]).trim(), "[]");
    git(&f.local, &["branch", "--set-upstream-to=origin/main"]);

    for interval in ["1", "31536000"] {
        f.ok(&["add", path, "--interval", interval]);
        let rows: serde_json::Value = serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
        assert_eq!(rows[0]["interval"], interval.parse::<u64>().unwrap());
        assert!(rows[0].get("auto_push").is_none());
        assert!(!f.output(&["add", path, "--interval", "1"]).status.success());
        fs::write(f.local.join("untracked"), "keep\n").unwrap();
        f.ok(&["remove", path]);
        assert_eq!(
            fs::read_to_string(f.local.join("untracked")).unwrap(),
            "keep\n"
        );
        assert_eq!(git(&f.local, &["status", "--porcelain"]), "?? untracked");
        assert_eq!(f.ok(&["status", "--json"]).trim(), "[]");
    }
}

#[test]
fn nested_repository_and_state_directory_are_rejected_without_changing_registration() {
    let f = Fixture::new();
    f.add(&[]);
    let child = f.local.join("nested");
    fs::create_dir(&child).unwrap();
    git(&child, &["init", "--initial-branch=main"]);
    git(&child, &["config", "user.name", "Fixture"]);
    git(&child, &["config", "user.email", "fixture@example.invalid"]);
    git(&child, &["commit", "--allow-empty", "-m", "initial"]);
    git(
        &child,
        &["remote", "add", "origin", f.remote.to_str().unwrap()],
    );
    git(&child, &["fetch", "origin"]);
    git(&child, &["branch", "--set-upstream-to=origin/main", "main"]);
    assert!(
        !f.output(&["add", child.to_str().unwrap(), "--interval", "1"])
            .status
            .success()
    );
    let rows: serde_json::Value = serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1);

    let state_inside_repo = f.local.join("state-inside");
    let output = isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
        .arg("--state-dir")
        .arg(state_inside_repo)
        .args(["add", f.local.to_str().unwrap(), "--interval", "1"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("state directory"));
    let output = isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
        .arg("--state-dir")
        .arg(f.tmp.path())
        .args(["add", f.local.to_str().unwrap(), "--interval", "1"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("state directory"));
}

#[test]
fn invalid_registration_options_do_not_create_a_registry_entry() {
    let f = Fixture::new();
    let path = f.local.to_str().unwrap();
    for extra in [
        vec!["--webhook-env", "1INVALID"],
        vec!["--webhook-env", "BAD-NAME"],
        vec!["--agent-bin", "/bin/false"],
        vec!["--agent", "omp", "--agent-bin", "relative"],
    ] {
        let mut args = vec!["add", path, "--interval", "1"];
        args.extend(extra);
        assert!(!f.output(&args).status.success(), "{args:?}");
        assert_eq!(f.ok(&["status", "--json"]).trim(), "[]");
    }
}
