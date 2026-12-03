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

#[test_case((); "등록 루트 잠금 경합 시 재통합은 Git 상태와 보류를 변경하지 않는다")]
fn reconcile_uses_registered_root_lock_before_any_git_changes(_: ()) {
    let f = pending();
    f.upstream_change("later", "later\n");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(f.tmp.path().join("state/repo-1.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let p = tip(&f.local);
    let u = tip(&f.remote);
    assert!(
        !f.output(&["sync", f.local.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(status(&f)["pending_commit"], p);
    assert_eq!(tip(&f.local), p);
    assert_eq!(tip(&f.remote), u);
}
