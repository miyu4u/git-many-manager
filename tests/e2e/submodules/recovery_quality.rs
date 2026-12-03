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
        path.parent()
            .unwrap()
            .canonicalize()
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
    f.register();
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

#[test_case((); "자식 HEAD가 바뀌면 원격을 유지하고 기록이 다시 일치하면 게시한다")]
fn changed_pending_leaf_head_preserves_hold_and_all_ancestors(_: ()) {
    let f = Fixture::new();
    f.register();
    let before = f.remote_tips();
    git(
        &f.leaf,
        &["commit", "--allow-empty", "-m", "recorded snapshot"],
    );
    let pending = tip(&f.leaf, "HEAD");
    let registry: Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/registry.json")).unwrap())
            .unwrap();
    let target = registry["repos"][0]["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["path"] == "mid/leaf")
        .unwrap()["target"]
        .clone();
    let hold = serde_json::json!({"state":"pending", "commit":pending, "module":"mid/leaf", "target":target});
    fs::write(
        state_path(&f),
        serde_json::to_vec(&serde_json::json!({"hold":hold})).unwrap(),
    )
    .unwrap();
    git(&f.leaf, &["commit", "--allow-empty", "-m", "changed HEAD"]);
    let changed = tip(&f.leaf, "HEAD");
    let recorded = fs::read(state_path(&f)).unwrap();
    f.assert_sync_refused();
    assert_eq!(fs::read(state_path(&f)).unwrap(), recorded);
    assert_preserved(&f, &before, &hold, &changed);
    git(&f.leaf, &["reset", "--soft", &pending]);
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
    let out = f.cli(&["sync", path_str(&f.root)]);
    assert!(!out.status.success(), "{case}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("recovery:"));
    assert_preserved(&f, &before, &hold, &merged);
    assert_eq!(f.status()[0]["state"], "interrupted_integration");
}
