use super::*;
use test_case::test_case;

#[test_case(false; "중첩 자식 보류를 재통합하면 재승인 전 모든 원격과 부모 gitlink를 보존한다")]
#[cfg_attr(feature = "test-fault-injection", test_case(true; "중첩 자식 재통합 완료 직후 중단돼도 원본 증거와 부모 gitlink를 보존한다"))]
fn reconcile_nested_pending_never_publishes_parent_before_child_approval(interrupt: bool) {
    let f = Fixture::new();
    let base = f.tmp.path().canonicalize().unwrap();
    for path in [
        &f.root,
        &f.mid,
        &f.leaf,
        &f.root_remote,
        &f.mid_remote,
        &f.leaf_remote,
    ] {
        assert!(path.canonicalize().unwrap().starts_with(&base));
    }
    let agent = f.tmp.path().join("reconcile-leaf-agent");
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
    let calls = crate::cli::commit_message::configure_message(
        f.tmp.path(),
        crate::cli::commit_message::REPLY,
        &["mid/leaf/base"],
    );
    let before = f.remote_tips();
    let peer = f.tmp.path().join("reconcile-leaf-peer");
    clone_into(&f.leaf_remote, &peer);
    fs::write(peer.join("base"), "remote edit\n").unwrap();
    git(&peer, &["commit", "-am", "remote edit"]);
    git(&peer, &["push"]);
    fs::write(f.leaf.join("base"), "local edit\n").unwrap();
    f.sync();
    let original = tip(&f.leaf, "HEAD");
    assert_eq!(f.status()[0]["pending_module"], "mid/leaf");
    fs::write(peer.join("later"), "later remote\n").unwrap();
    git(&peer, &["add", "later"]);
    git(&peer, &["commit", "-m", "later remote"]);
    git(&peer, &["push"]);
    let incoming = tip(&peer, "HEAD");
    let held = [before[0].clone(), before[1].clone(), incoming.clone()];
    assert!(!f.cli(&["approve", path_str(&f.root)]).status.success());
    if interrupt {
        let out = isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
            .arg("--state-dir")
            .arg(f.tmp.path().join("state"))
            .env("GMM_TEST_STATE_FAULT", "pending:before:error")
            .args(["reconcile", path_str(&f.root)])
            .output()
            .unwrap();
        assert!(!out.status.success());
        let row = f.status().remove(0);
        assert_eq!(row["pending_module"], "mid/leaf");
        assert_eq!(row["pending_commit"], original);
        assert_eq!(f.remote_tips(), held);
        f.assert_parents_unchanged(&before[0], &before[1]);
        checked(f.cli(&["resume", path_str(&f.root)]), &["resume"]);
    } else {
        checked(f.cli(&["reconcile", path_str(&f.root)]), &["reconcile"]);
    }
    let merged = tip(&f.leaf, "HEAD");
    let requests = crate::cli::commit_message::read_calls(&calls);
    assert_eq!(requests.len(), 3);
    for (request, kind) in requests
        .iter()
        .zip(["snapshot", "conflict-merge", "reconcile"])
    {
        assert_eq!(request["kind"], kind);
    }
    assert_eq!(
        requests[0]["changes"]["public_paths"],
        serde_json::json!(["base"])
    );
    assert!(git(&f.leaf, &["show", "-s", "--format=%B", "HEAD"]).contains("Generated fixture"));
    assert_ne!(merged, original);
    for parent in [&original, &incoming] {
        git(&f.leaf, &["merge-base", "--is-ancestor", parent, &merged]);
    }
    let row = f.status().remove(0);
    assert_eq!(row["state"], "pending");
    assert_eq!(row["pending_module"], "mid/leaf");
    assert_eq!(row["pending_commit"], merged);
    assert_eq!(row["path"], path_str(&f.root));
    assert_eq!(f.remote_tips(), held);
    f.assert_parents_unchanged(&before[0], &before[1]);
    f.sync();
    assert_eq!(f.remote_tips(), held);
    f.assert_parents_unchanged(&before[0], &before[1]);
    checked(f.cli(&["approve", path_str(&f.root)]), &["approve"]);
    assert_eq!(
        f.remote_tips(),
        [before[0].clone(), before[1].clone(), merged.clone()]
    );
    f.assert_parents_unchanged(&before[0], &before[1]);
    f.sync();
    let [root, mid, leaf] = f.remote_tips();
    assert_eq!(leaf, merged);
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
}
