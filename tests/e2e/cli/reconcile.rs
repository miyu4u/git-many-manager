use super::*;
use serde_json::Value;
use test_case::test_case;

pub(super) fn pending() -> Fixture {
    let f = super::recovery::pending_fixture();
    for path in [&f.local, &f.other, &f.remote] {
        assert!(
            path.canonicalize()
                .unwrap()
                .starts_with(f.tmp.path().canonicalize().unwrap())
        );
    }
    f
}

pub(super) fn status(f: &Fixture) -> Value {
    serde_json::from_str::<Value>(&f.ok(&["status", "--json"])).unwrap()[0].clone()
}

pub(super) fn tip(path: &Path) -> String {
    git(path, &["rev-parse", "main"])
}

pub(super) fn assert_pending(f: &Fixture, expected: &str) {
    let row = status(f);
    assert_eq!(row["state"], "pending");
    assert_eq!(row["pending_commit"], expected);
    assert!(row["pending_module"].is_null());
    assert_eq!(
        row["path"],
        f.local.canonicalize().unwrap().to_str().unwrap()
    );
}

#[test_case((); "두 clone의 원격 분기 후 재통합은 양쪽 커밋을 보존하고 재승인 전 푸시하지 않는다")]
fn reconcile_two_clone_divergence_requires_fresh_approval_without_push(_: ()) {
    let f = pending();
    let p = tip(&f.local);
    f.upstream_change("later", "later remote\n");
    let u = tip(&f.remote);
    let path = f.local.to_str().unwrap();
    assert!(!f.output(&["approve", path]).status.success());
    assert_pending(&f, &p);
    assert!(f.ok(&["reconcile", path]).contains("pending"));
    let merged = tip(&f.local);
    assert_ne!(merged, p);
    for parent in [&p, &u] {
        git(&f.local, &["merge-base", "--is-ancestor", parent, &merged]);
    }
    assert_eq!(tip(&f.remote), u);
    assert_pending(&f, &merged);
    assert!(!f.output(&["resume", path]).status.success());
    assert!(f.sync().contains("pending"));
    assert_eq!(tip(&f.remote), u);
    f.ok(&["approve", path]);
    assert_eq!(tip(&f.remote), merged);
}

#[test_case((); "원격이 보류 커밋과 같거나 포함하면 게시를 확인한 보류만 해제한다")]
fn reconcile_already_published_equal_or_descendant_clears_only_verified_hold(_: ()) {
    for descendant in [false, true] {
        let f = pending();
        let p = tip(&f.local);
        git(&f.local, &["push", "origin", "main"]);
        if descendant {
            git(&f.other, &["pull", "--ff-only"]);
            f.upstream_change("later", "descendant\n");
        }
        let remote = tip(&f.remote);
        f.ok(&["reconcile", f.local.to_str().unwrap()]);
        assert_eq!(tip(&f.local), p);
        assert_eq!(tip(&f.remote), remote);
        assert!(status(&f)["pending_commit"].is_null());
        assert_ne!(status(&f)["state"], "pending");
    }
}

#[test_case((); "HEAD 작업 트리 진행 작업 또는 등록 대상이 바뀌면 보류와 로컬 작업을 보존한다")]
fn reconcile_preflight_errors_preserve_pending_commit_and_local_work(_: ()) {
    for kind in [
        "head",
        "dirty",
        "untracked",
        "staged",
        "operation",
        "endpoint",
        "upstream",
    ] {
        let f = pending();
        let p = tip(&f.local);
        f.upstream_change("later", "later\n");
        let remote = tip(&f.remote);
        let state_path = f.tmp.path().join("state/repo-1.json");
        let before = fs::read(&state_path).unwrap();
        match kind {
            "head" => {
                git(&f.local, &["commit", "--allow-empty", "-m", "external"]);
            }
            "dirty" | "staged" => {
                fs::write(f.local.join("shared"), "local work\n").unwrap();
                if kind == "staged" {
                    git(&f.local, &["add", "shared"]);
                }
            }
            "untracked" => {
                fs::write(f.local.join("untracked"), "local work\n").unwrap();
            }
            "operation" => {
                fs::write(f.local.join(".git/MERGE_HEAD"), format!("{remote}\n")).unwrap();
            }
            "endpoint" => {
                git(
                    &f.local,
                    &[
                        "remote",
                        "set-url",
                        "--push",
                        "origin",
                        f.other.to_str().unwrap(),
                    ],
                );
            }
            "upstream" => {
                git(
                    &f.local,
                    &["config", "branch.main.merge", "refs/heads/other"],
                );
            }
            _ => unreachable!(),
        }
        let head = tip(&f.local);
        let work = git(&f.local, &["status", "--porcelain"]);
        let out = f.output(&["reconcile", f.local.to_str().unwrap()]);
        assert!(!out.status.success(), "{kind}");
        let diagnostic = String::from_utf8_lossy(&out.stderr);
        assert!(diagnostic.contains(&p), "{kind}: {diagnostic}");
        assert!(
            diagnostic.contains(f.local.to_str().unwrap()),
            "{kind}: {diagnostic}"
        );
        if kind == "head" {
            assert!(diagnostic.contains(&head));
            assert!(diagnostic.contains("restore the exact pending HEAD"));
        }
        assert_eq!(fs::read(&state_path).unwrap(), before, "{kind}");
        assert_eq!(tip(&f.local), head, "{kind}");
        assert_eq!(git(&f.local, &["status", "--porcelain"]), work, "{kind}");
        assert_eq!(tip(&f.remote), remote, "{kind}");
        assert_pending(&f, &p);
    }
}

#[test_case((); "가져오기 원격에만 보류 커밋이 있으면 다른 푸시 원격의 보류를 해제하지 않는다")]
fn reconcile_fetch_only_publication_cannot_clear_different_push_endpoint(_: ()) {
    let f = Fixture::new();
    let push_remote = f.tmp.path().join("push.git");
    git(
        f.tmp.path(),
        &[
            "clone",
            "--bare",
            f.remote.to_str().unwrap(),
            push_remote.to_str().unwrap(),
        ],
    );
    git(
        &f.local,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            push_remote.to_str().unwrap(),
        ],
    );
    let agent = f.script();
    f.add(&[
        "--agent",
        "omp",
        "--agent-bin",
        agent.to_str().unwrap(),
        "--auto-push",
        "false",
    ]);
    f.upstream_change("shared", "remote\n");
    fs::write(f.local.join("shared"), "local\n").unwrap();
    assert!(f.sync().contains("pending"));
    let p = tip(&f.local);
    let push_before = tip(&push_remote);
    git(&f.local, &["push", f.remote.to_str().unwrap(), "main"]);
    let state = fs::read(f.tmp.path().join("state/repo-1.json")).unwrap();
    let out = f.output(&["reconcile", f.local.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("push endpoint"));
    assert_pending(&f, &p);
    assert_eq!(
        fs::read(f.tmp.path().join("state/repo-1.json")).unwrap(),
        state
    );
    assert_eq!(tip(&f.remote), p);
    assert_eq!(tip(&push_remote), push_before);
}

#[test_case((); "원격이 보류 커밋보다 뒤처지면 원본 보류와 기존 승인 경로를 유지한다")]
fn reconcile_remote_behind_preserves_original_approve_path(_: ()) {
    let f = pending();
    let p = tip(&f.local);
    let remote = tip(&f.remote);
    let out = f.output(&["reconcile", f.local.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("use approve ROOT"));
    assert_pending(&f, &p);
    assert_eq!(tip(&f.remote), remote);
    f.ok(&["approve", f.local.to_str().unwrap()]);
    assert_eq!(tip(&f.remote), p);
}

#[test_case((); "재통합 충돌을 취소하면 원본 보류를 복원하고 수동 해결하면 새 승인을 요구한다")]
fn reconcile_conflict_abort_restores_pending_and_manual_merge_requires_review(_: ()) {
    for abort in [true, false] {
        let f = pending();
        let p = tip(&f.local);
        f.upstream_change("shared", "remote again\n");
        let u = tip(&f.remote);
        let path = f.local.to_str().unwrap();
        let out = f.output(&["reconcile", path]);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("merge --abort"));
        let row = status(&f);
        assert_eq!(row["pending_commit"], p);
        assert!(!f.output(&["resume", path]).status.success());
        if abort {
            git(&f.local, &["merge", "--abort"]);
        } else {
            fs::write(f.local.join("shared"), "manually reconciled\n").unwrap();
            git(&f.local, &["add", "shared"]);
            git(&f.local, &["commit", "-m", "manual reconcile"]);
        }
        let expected = tip(&f.local);
        f.ok(&["resume", path]);
        assert_pending(&f, &expected);
        assert_eq!(expected == p, abort);
        assert!(f.sync().contains("pending"));
        assert_eq!(tip(&f.remote), u);
    }
}

#[test_case((); "등록 루트 잠금 경합 시 재통합은 Git 상태와 보류를 변경하지 않는다")]
fn reconcile_uses_registered_root_lock_before_any_git_changes(_: ()) {
    let f = pending();
    f.upstream_change("later", "later\n");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.tmp.path().join("state/repo-1.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let p = tip(&f.local);
    let u = tip(&f.remote);
    assert!(
        !f.output(&["reconcile", f.local.to_str().unwrap()])
            .status
            .success()
    );
    assert_pending(&f, &p);
    assert_eq!(tip(&f.local), p);
    assert_eq!(tip(&f.remote), u);
}
