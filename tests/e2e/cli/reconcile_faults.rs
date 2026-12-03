use super::{reconcile::*, *};
use test_case::test_case;

#[test_case((); "재통합 상태 저장 실패 또는 종료 시 원본 승인과 새 결과를 게시하지 않고 복구한다")]
fn reconcile_state_faults_preserve_original_or_merged_pending(_: ()) {
    use std::os::unix::process::ExitStatusExt;
    for (phase, point, kill) in [
        ("reconcile", "before", false),
        ("reconcile", "before", true),
        ("reconcile", "after", false),
        ("reconcile", "after", true),
        ("reconcile", "saved", false),
        ("reconcile", "saved", true),
        ("pending", "before", false),
        ("pending", "before", true),
        ("pending", "after", false),
        ("pending", "after", true),
        ("pending", "saved", false),
        ("pending", "saved", true),
    ] {
        let f = pending();
        let original = tip(&f.local);
        f.upstream_change("later", "later\n");
        let remote = tip(&f.remote);
        let path = f.local.to_str().unwrap();
        let fault = format!("{phase}:{point}:{}", if kill { "kill" } else { "error" });
        let out = f
            .cmd()
            .env("GMM_TEST_STATE_FAULT", &fault)
            .args(["reconcile", path])
            .output()
            .unwrap();
        if kill {
            assert_eq!(out.status.signal(), Some(libc::SIGKILL), "{fault}");
        } else {
            assert!(!out.status.success(), "{fault}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("injected state failure"),
                "{fault}"
            );
        }
        let head = tip(&f.local);
        assert_eq!(head == original, phase == "reconcile", "{fault}");
        assert_eq!(tip(&f.remote), remote, "{fault}");
        let state: serde_json::Value =
            serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap())
                .unwrap();
        if state["hold"]["state"] == "active" {
            assert_eq!(state["hold"]["operation"]["stage"], "reconcile");
            assert_eq!(state["hold"]["operation"]["current"], original);
            assert_eq!(state["hold"]["operation"]["incoming"], remote);
            assert_eq!(status(&f)["pending_commit"], original);
            f.ok(&["resume", path]);
        }
        assert_pending(&f, &head);
        assert!(f.sync().contains("pending"));
        assert_eq!(tip(&f.remote), remote);
    }
}

#[test_case((); "자동 푸시 등록에서도 완료 직후 중단된 재통합 결과는 재승인 대기로 복구한다")]
fn reconcile_interrupted_result_requires_approval_even_with_auto_push(_: ()) {
    let f = pending();
    // Changing this policy does not alter the saved target evidence.
    let registry = f.tmp.path().join("state/registry.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
    value["repos"][0]["auto_push"] = true.into();
    fs::write(&registry, serde_json::to_vec(&value).unwrap()).unwrap();
    f.upstream_change("later", "later\n");
    let remote = tip(&f.remote);
    let path = f.local.to_str().unwrap();
    let out = f
        .cmd()
        .env("GMM_TEST_STATE_FAULT", "pending:before:error")
        .args(["reconcile", path])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let merged = tip(&f.local);
    f.ok(&["resume", path]);
    assert_pending(&f, &merged);
    assert!(f.sync().contains("pending"));
    assert_eq!(tip(&f.remote), remote);
    f.ok(&["approve", path]);
    assert_eq!(tip(&f.remote), merged);
}
