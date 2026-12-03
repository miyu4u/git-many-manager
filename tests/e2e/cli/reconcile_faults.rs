use super::*;
use test_case::test_case;

#[test_case("reconcile:before:error"; "재통합 기록 쓰기 실패 뒤 자동 동기화가 게시한다")]
#[test_case("pending:before:error"; "재통합 커밋 직후 기록 쓰기 실패를 복구한다")]
#[test_case("publishing:saved:kill"; "전송 직전 종료 뒤 다음 동기화가 게시한다")]
fn publication_faults_recover(fault: &str) {
    let f = super::reconcile::pending();
    let prior = super::reconcile::tip(&f.local);
    f.upstream_change("later", "upstream\n");
    let incoming = super::reconcile::tip(&f.remote);
    let path = f.local.to_str().unwrap();
    let attempt = f
        .cmd()
        .env("GMM_TEST_STATE_FAULT", fault)
        .args(["sync", path])
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    assert_eq!(super::reconcile::tip(&f.remote), incoming);
    f.sync();
    for parent in [&prior, &incoming] {
        git(&f.remote, &["merge-base", "--is-ancestor", parent, "main"]);
    }
    assert_eq!(super::reconcile::status(&f)["state"], "ready");
}
