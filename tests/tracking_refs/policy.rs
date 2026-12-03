use super::fixture::{Fixture, git, isolated};
use std::{fs, process::Command};
use test_case::test_case;

#[test_case("+refs/heads/*:refs/remotes/origin/*", "refs/remotes/origin/main"; "기본 refspec으로 fast-forward하면 tracking과 ahead behind가 일치한다")]
#[test_case("+refs/heads/main:refs/cache/upstream", "refs/cache/upstream"; "사용자 지정 refspec으로 fast-forward하면 해당 목적지만 갱신한다")]
fn fast_forward(spec: &str, destination: &str) {
    let f = Fixture::new();
    f.specs(&[spec]);
    git(&f.local, &["update-ref", destination, &f.base]);
    assert_eq!(
        git(
            &f.local,
            &["rev-parse", "--symbolic-full-name", "@{upstream}"]
        ),
        destination
    );
    f.add();
    let incoming = f.incoming();
    f.success();
    for reference in ["HEAD", destination, "FETCH_HEAD"] {
        assert_eq!(git(&f.local, &["rev-parse", reference]), incoming);
    }
    assert_eq!(
        git(
            &f.local,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]
        ),
        "0\t0"
    );
    if destination != "refs/remotes/origin/main" {
        assert_eq!(
            git(&f.local, &["rev-parse", "refs/remotes/origin/main"]),
            f.base
        );
    }
    f.unchanged();
}

#[test_case("negative"; "축약 negative 설정은 Git과 같이 전체 upstream 추적을 제외하지 않는다")]
#[test_case("head"; "빈 source 설정은 등록 upstream 추적을 방해하지 않는다")]
fn additional_git_refspec(mode: &str) {
    let f = Fixture::new();
    let extra = if mode == "negative" {
        "^main"
    } else {
        ":refs/cache/head"
    };
    f.specs(&["+refs/heads/*:refs/remotes/origin/*", extra]);
    assert_eq!(
        git(
            &f.local,
            &["rev-parse", "--symbolic-full-name", "@{upstream}"]
        ),
        "refs/remotes/origin/main"
    );
    f.add();
    let incoming = f.incoming();
    f.success();
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), incoming);
    assert_eq!(
        git(&f.local, &["rev-parse", "refs/remotes/origin/main"]),
        incoming
    );
    assert!(
        git(
            &f.local,
            &["for-each-ref", "--format=%(refname)", "refs/cache/head"]
        )
        .is_empty()
    );
    f.unchanged();
}

#[test_case("missing"; "매핑이 없으면 FETCH_HEAD와 작업 트리만 갱신하고 추적 ref는 보존한다")]
#[test_case("negative"; "negative로 제외되면 FETCH_HEAD와 작업 트리만 갱신한다")]
#[test_case("abbreviated"; "축약 source는 Git 업스트림 해석과 같이 매핑 없음으로 처리한다")]
fn no_mapping(mode: &str) {
    let f = Fixture::new();
    if mode == "missing" {
        f.specs(&[]);
    } else if mode == "negative" {
        f.specs(&["+refs/heads/*:refs/remotes/origin/*", "^refs/heads/main"]);
    } else {
        f.specs(&["main:refs/remotes/custom/main"]);
        let out = isolated(Command::new("git").current_dir(&f.local))
            .args(["rev-parse", "--symbolic-full-name", "@{upstream}"])
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "Git must also report no tracking mapping"
        );
    }
    f.add();
    let incoming = f.incoming();
    f.success();
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), incoming);
    assert_eq!(git(&f.local, &["rev-parse", "FETCH_HEAD"]), incoming);
    assert_eq!(
        git(&f.local, &["rev-parse", "refs/remotes/origin/main"]),
        f.base
    );
    f.unchanged();
}

#[test_case(false; "비강제 rewrite는 FETCH_HEAD를 남기고 tracking과 HEAD를 보호한다")]
#[test_case(true; "강제 rewrite는 관측한 원격 OID로 tracking만 되돌린다")]
fn remote_rewrite(force: bool) {
    let f = Fixture::new();
    let newer = f.incoming();
    f.add();
    f.success();
    // Rewind remote, then exercise fetch without allowing the normal local-ahead push.
    git(&f.remote, &["update-ref", "refs/heads/main", &f.base]);
    let deny = f.remote.join("hooks/pre-receive");
    assert!(deny.starts_with(f.tmp.path()));
    fs::write(&deny, "#!/bin/sh\nexit 1\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&deny, fs::Permissions::from_mode(0o700)).unwrap();
    if !force {
        f.specs(&["refs/heads/*:refs/remotes/origin/*"]);
    }
    let out = f.sync();
    assert!(!out.status.success());
    assert_eq!(git(&f.local, &["rev-parse", "FETCH_HEAD"]), f.base);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), newer);
    assert_eq!(
        git(&f.local, &["rev-parse", "refs/remotes/origin/main"]),
        if force {
            f.base.as_str()
        } else {
            newer.as_str()
        }
    );
    if !force {
        assert!(String::from_utf8_lossy(&out.stderr).contains("requires '+' fetch refspec"));
    }
    f.unchanged();
}

#[test_case("ambiguous"; "복수 목적지 입력은 fetch 전에 오류를 반환한다")]
#[test_case("branch"; "로컬 브랜치 목적지는 fetch 전에 거부한다")]
#[test_case("tag"; "태그 목적지는 fetch 전에 거부한다")]
#[test_case("symbolic"; "심볼릭 tracking 목적지는 fetch 전에 거부한다")]
fn invalid_destination(mode: &str) {
    let f = Fixture::new();
    match mode {
        "ambiguous" => f.specs(&[
            "refs/heads/main:refs/cache/a",
            "refs/heads/main:refs/cache/b",
        ]),
        "branch" => f.specs(&["refs/heads/main:refs/heads/other"]),
        "tag" => f.specs(&["refs/heads/main:refs/tags/keep"]),
        _ => {
            git(
                &f.local,
                &[
                    "symbolic-ref",
                    "refs/remotes/origin/main",
                    "refs/heads/other",
                ],
            );
        }
    }
    f.add();
    f.incoming();
    let out = f.sync();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("tracking:"));
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), f.base);
    f.unchanged();
}
