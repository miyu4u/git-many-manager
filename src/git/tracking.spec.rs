use super::*;
use std::fs;
use test_case::test_case;

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    git(tmp.path(), "fixture", &["init", "--initial-branch=main"]).unwrap();
    git(
        tmp.path(),
        "fixture",
        &["config", "user.name", "Tracking fixture"],
    )
    .unwrap();
    git(
        tmp.path(),
        "fixture",
        &["config", "user.email", "tracking@example.invalid"],
    )
    .unwrap();
    tmp
}

fn commit(root: &Path, text: &str) -> String {
    assert!(
        root.starts_with(std::env::temp_dir().canonicalize().unwrap())
            || root.starts_with(std::env::temp_dir())
    );
    fs::write(root.join("file"), text).unwrap();
    git(root, "fixture", &["add", "file"]).unwrap();
    git(root, "fixture", &["commit", "-m", text]).unwrap();
    super::super::super::command::line(root, "fixture", &["rev-parse", "HEAD"]).unwrap()
}

#[test_case(&["+refs/heads/*:refs/remotes/origin/*"], Some(("refs/remotes/origin/main", true)); "와일드카드 입력은 업스트림 목적지를 계산한다")]
#[test_case(&["main:refs/remotes/x/main"], None; "축약 브랜치 입력은 Git과 같이 전체 업스트림의 매핑 없음으로 처리한다")]
#[test_case(&["+refs/heads/main:refs/cache/current"], Some(("refs/cache/current", true)); "정확한 사용자 매핑은 사용자 namespace 목적지를 사용한다")]
#[test_case(&["+refs/heads/*:refs/remotes/o/*", "^refs/heads/main"], None; "정확한 negative 입력은 추적 갱신을 제외한다")]
#[test_case(&["+refs/heads/*:refs/remotes/o/*", "^refs/heads/m*"], None; "와일드카드 negative 입력은 추적 갱신을 제외한다")]
#[test_case(&["+refs/heads/*:refs/remotes/o/*", "^main"], Some(("refs/remotes/o/main", true)); "축약 negative 입력은 전체 업스트림을 제외하지 않는다")]
#[test_case(&["refs/heads/other:refs/remotes/o/other"], None; "다른 브랜치 매핑만 있으면 갱신하지 않는다")]
#[test_case(&["refs/heads/main"], None; "목적지가 없는 입력은 갱신하지 않는다")]
#[test_case(&[":refs/cache/head"], None; "빈 source는 원격 HEAD를 뜻하며 전체 업스트림에 대응하지 않는다")]
#[test_case(&[], None; "refspec 설정이 없으면 갱신하지 않는다")]
#[test_case(&["+refs/heads/main:refs/remotes/o/main", "refs/heads/main:refs/remotes/o/main"], Some(("refs/remotes/o/main", false)); "중복 목적지는 비강제 규칙을 유지한다")]
fn resolve(specs: &[&str], expected: Option<(&str, bool)>) {
    let tmp = fixture();
    let specs = specs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let actual = mapping(tmp.path(), &specs, "refs/heads/main").unwrap();
    assert_eq!(
        actual.as_ref().map(|m| (m.destination.as_str(), m.force)),
        expected
    );
}

#[test_case(&["refs/heads/main:refs/remotes/a/main", "refs/heads/main:refs/remotes/b/main"]; "서로 다른 목적지 입력은 모호함 오류를 반환한다")]
#[test_case(&["refs/heads/main:refs/heads/local"]; "로컬 브랜치 목적지 입력은 거부한다")]
#[test_case(&["refs/heads/main:refs/tags/tag"]; "태그 목적지 입력은 거부한다")]
#[test_case(&["refs/heads/*:refs/remotes/a/main"]; "대응하지 않는 와일드카드 입력은 거부한다")]
#[test_case(&["^refs/heads/main:refs/remotes/a/main"]; "목적지가 있는 negative 입력은 거부한다")]
fn reject_mapping(specs: &[&str]) {
    let tmp = fixture();
    assert!(
        mapping(
            tmp.path(),
            &specs.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            "refs/heads/main"
        )
        .is_err()
    );
}

#[test_case(false; "비강제 설정에서 원격 rewrite 관측은 기존 추적값을 보존한다")]
#[test_case(true; "강제 설정에서 원격 rewrite 관측은 추적값을 갱신한다")]
fn rewrite(force: bool) {
    let tmp = fixture();
    let root = tmp.path();
    let base = commit(root, "base");
    let newer = commit(root, "newer");
    let spec = format!(
        "{}refs/heads/*:refs/remotes/o/*",
        if force { "+" } else { "" }
    );
    git(root, "fixture", &["config", "remote.o.fetch", &spec]).unwrap();
    git(
        root,
        "fixture",
        &["update-ref", "refs/remotes/o/main", &newer],
    )
    .unwrap();
    let tracking = Tracking::prepare(root, "o", "refs/heads/main").unwrap();
    assert_eq!(tracking.update(root, &base).is_ok(), force);
    assert_eq!(
        previous(root, "refs/remotes/o/main").unwrap().unwrap(),
        if force { base } else { newer }
    );
}

#[test_case("oid"; "전송 중 목적지 OID 변경은 덮어쓰지 않는다")]
#[test_case("config"; "전송 중 refspec 변경은 덮어쓰지 않는다")]
#[test_case("symbolic"; "전송 중 심볼릭 목적지 변경은 덮어쓰지 않는다")]
fn concurrent_change(change: &str) {
    let tmp = fixture();
    let root = tmp.path();
    let base = commit(root, "base");
    let newer = commit(root, "newer");
    git(
        root,
        "fixture",
        &["config", "remote.o.fetch", "+refs/heads/*:refs/remotes/o/*"],
    )
    .unwrap();
    git(
        root,
        "fixture",
        &["update-ref", "refs/remotes/o/main", &base],
    )
    .unwrap();
    let tracking = Tracking::prepare(root, "o", "refs/heads/main").unwrap();
    match change {
        "oid" => git(
            root,
            "fixture",
            &["update-ref", "refs/remotes/o/main", &newer],
        )
        .unwrap(),
        "config" => git(
            root,
            "fixture",
            &["config", "remote.o.fetch", "+refs/heads/*:refs/cache/*"],
        )
        .unwrap(),
        _ => git(
            root,
            "fixture",
            &["symbolic-ref", "refs/remotes/o/main", "refs/heads/main"],
        )
        .unwrap(),
    };
    assert!(tracking.update(root, &base).is_err());
    if change == "symbolic" {
        assert!(previous(root, "refs/remotes/o/main").is_err());
    } else {
        assert_eq!(
            previous(root, "refs/remotes/o/main").unwrap().unwrap(),
            if change == "oid" { newer } else { base }
        );
    }
}

#[test_case(false; "기존 유효한 심볼릭 추적 참조는 갱신 전에 거부한다")]
#[test_case(true; "댕글링 심볼릭 추적 참조는 갱신 전에 거부한다")]
fn symbolic_destination(dangling: bool) {
    let tmp = fixture();
    let root = tmp.path();
    commit(root, "base");
    git(
        root,
        "fixture",
        &["config", "remote.o.fetch", "+refs/heads/*:refs/remotes/o/*"],
    )
    .unwrap();
    git(
        root,
        "fixture",
        &[
            "symbolic-ref",
            "refs/remotes/o/main",
            if dangling {
                "refs/heads/missing"
            } else {
                "refs/heads/main"
            },
        ],
    )
    .unwrap();
    assert!(Tracking::prepare(root, "o", "refs/heads/main").is_err());
}

#[test_case(false; "기존 OID가 바뀐 경우 update-ref CAS는 덮어쓰기를 거부한다")]
#[test_case(true; "동시에 생성한 심볼릭 ref는 영 OID CAS로 덮어쓰지 않는다")]
fn git_cas_guarantee(symbolic: bool) {
    let tmp = fixture();
    let root = tmp.path();
    let base = commit(root, "base");
    let newer = commit(root, "newer");
    let expected = if symbolic {
        git(
            root,
            "fixture",
            &["symbolic-ref", "refs/remotes/o/main", "refs/heads/missing"],
        )
        .unwrap();
        "0".repeat(base.len())
    } else {
        git(
            root,
            "fixture",
            &["update-ref", "refs/remotes/o/main", &newer],
        )
        .unwrap();
        base.clone()
    };
    assert!(
        git(
            root,
            "tracking CAS",
            &[
                "update-ref",
                "--no-deref",
                "refs/remotes/o/main",
                &base,
                &expected
            ]
        )
        .is_err()
    );
}

#[test_case((); "동일 OID 심볼릭 전환을 CAS가 정규화해도 작업 브랜치는 보존한다")]
fn same_oid_symbolic_cas(_: ()) {
    let tmp = fixture();
    let root = tmp.path();
    let base = commit(root, "base");
    git(
        root,
        "fixture",
        &["symbolic-ref", "refs/remotes/o/main", "refs/heads/main"],
    )
    .unwrap();
    git(
        root,
        "tracking CAS",
        &[
            "update-ref",
            "--no-deref",
            "refs/remotes/o/main",
            &base,
            &base,
        ],
    )
    .unwrap();
    assert!(git(root, "fixture", &["symbolic-ref", "refs/remotes/o/main"]).is_err());
    assert_eq!(
        previous(root, "refs/remotes/o/main").unwrap().unwrap(),
        base
    );
    assert_eq!(
        super::super::super::command::line(root, "fixture", &["rev-parse", "HEAD"]).unwrap(),
        base
    );
}
