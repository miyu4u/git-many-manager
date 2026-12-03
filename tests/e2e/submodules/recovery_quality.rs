use super::*;
use std::os::unix::process::ExitStatusExt;
use test_case::test_case;

fn assert_fixture_paths(f: &Fixture) {
    let base = f.tmp.path().canonicalize().unwrap();
    for path in [
        &f.root,
        &f.mid,
        &f.leaf,
        &f.root_remote,
        &f.mid_remote,
        &f.leaf_remote,
    ] {
        assert!(path.starts_with(&base), "{}", path.display());
    }
}

fn state_path(f: &Fixture) -> PathBuf {
    let path = f.tmp.path().join("state/repo-1.json");
    assert!(
        path.canonicalize()
            .unwrap()
            .starts_with(f.tmp.path().canonicalize().unwrap())
    );
    path
}

fn state(f: &Fixture) -> Value {
    serde_json::from_slice(&fs::read(state_path(f)).unwrap()).unwrap()
}

fn assert_preserved(f: &Fixture, before: &[String; 3], hold: &Value, leaf_head: &str) {
    assert_eq!(state(f)["hold"], *hold);
    assert_eq!(f.remote_tips(), *before);
    f.assert_parents_unchanged(&before[0], &before[1]);
    assert_eq!(tip(&f.leaf, "HEAD"), leaf_head);
    for root in [&f.root, &f.root_remote] {
        assert_gitlink(root, &before[0], "mid", &before[1]);
    }
    let pinned_leaf = git(&f.mid, &["rev-parse", "HEAD:leaf"]);
    for mid in [&f.mid, &f.mid_remote] {
        assert_gitlink(mid, &before[1], "leaf", &pinned_leaf);
    }
}

/// 자식의 비충돌 merge 커밋 직후 프로세스를 종료한 임시 fixture와 원격 OID를 반환한다.
pub(super) fn interrupted_clean_merge() -> (Fixture, [String; 3], String) {
    let f = Fixture::new();
    assert_fixture_paths(&f);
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
    assert!(hooks.starts_with(f.tmp.path().canonicalize().unwrap()));
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-commit");
    fs::write(
        &hook,
        "#!/bin/sh\nif git rev-parse -q --verify HEAD^2 >/dev/null; then kill -KILL $(ps -o ppid= -p $PPID); fi\n",
    ).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        f.cli(&["sync", path_str(&f.root)]).status.signal(),
        Some(libc::SIGKILL)
    );
    let merged = tip(&f.leaf, "HEAD");
    assert_eq!(tip(&f.leaf, "HEAD^2"), before[2]);
    assert_eq!(state(&f)["hold"]["operation"]["module"], "mid/leaf");
    fs::remove_file(hook).unwrap();
    (f, before, merged)
}

#[test_case((); "자식의 승인 대기 뒤 HEAD가 바뀌면 원격과 보류를 보존하고 기록 OID 복구 뒤 승인한다")]
fn changed_pending_leaf_head_preserves_hold_and_all_ancestors(_: ()) {
    let f = Fixture::new();
    assert_fixture_paths(&f);
    let script = f.tmp.path().join("resolver-changed-head");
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
    let peer = f.tmp.path().join("changed-head-peer");
    clone_into(&f.leaf_remote, &peer);
    fs::write(peer.join("base"), "remote edit\n").unwrap();
    git(&peer, &["commit", "-am", "remote edit"]);
    git(&peer, &["push"]);
    let before = f.remote_tips();
    fs::write(f.leaf.join("base"), "local edit\n").unwrap();
    f.sync();
    let pending = tip(&f.leaf, "HEAD");
    let hold = state(&f)["hold"].clone();
    assert_eq!(f.status()[0]["pending_module"], "mid/leaf");
    assert_eq!(f.status()[0]["pending_commit"], pending);
    git(
        &f.leaf,
        &["commit", "--allow-empty", "-m", "external head change"],
    );
    let changed = tip(&f.leaf, "HEAD");
    assert_ne!(changed, pending);
    let bytes = fs::read(state_path(&f)).unwrap();
    assert!(!f.cli(&["approve", path_str(&f.root)]).status.success());
    assert_eq!(fs::read(state_path(&f)).unwrap(), bytes);
    assert_preserved(&f, &before, &hold, &changed);
    f.sync();
    assert_preserved(&f, &before, &hold, &changed);
    assert_eq!(f.status()[0]["pending_module"], "mid/leaf");
    assert_eq!(f.status()[0]["pending_commit"], pending);
    // 빈 커밋만 추가했으므로 soft reset으로 fixture 작업 트리를 보존한다.
    git(&f.leaf, &["reset", "--soft", &pending]);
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

#[test_case("parents"; "자식 merge의 부모 증거가 다르면 resume과 sync가 보류와 조상 gitlink를 보존한다")]
#[test_case("tree"; "자식 merge의 tree 증거가 다르면 resume과 sync가 보류와 조상 gitlink를 보존한다")]
#[test_case("message"; "자식 merge의 메시지 증거가 다르면 resume과 sync가 보류와 조상 gitlink를 보존한다")]
#[test_case("target"; "자식 merge의 대상 증거가 다르면 resume과 sync가 보류와 조상 gitlink를 보존한다")]
fn mismatched_leaf_clean_merge_evidence_preserves_hold_and_all_ancestors(case: &str) {
    let (f, before, merged) = interrupted_clean_merge();
    let mut entry = state(&f);
    let operation = &mut entry["hold"]["operation"];
    match case {
        "parents" => operation["incoming"] = operation["initial_head"].clone(),
        "tree" => operation["stage"]["clean_merge"]["tree"] = tip(&f.leaf, "HEAD^1^{tree}").into(),
        "message" => operation["stage"]["clean_merge"]["message"] = "different message".into(),
        "target" => operation["target"]["upstream"] = "refs/heads/other".into(),
        _ => unreachable!(),
    }
    fs::write(state_path(&f), serde_json::to_vec(&entry).unwrap()).unwrap();
    let hold = entry["hold"].clone();
    let bytes = fs::read(state_path(&f)).unwrap();
    assert!(
        !f.cli(&["resume", path_str(&f.root)]).status.success(),
        "{case}"
    );
    assert_eq!(fs::read(state_path(&f)).unwrap(), bytes, "{case}");
    assert_preserved(&f, &before, &hold, &merged);
    f.sync();
    assert_preserved(&f, &before, &hold, &merged);
    assert_eq!(f.status()[0]["state"], "interrupted_integration");
}
