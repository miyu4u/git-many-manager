use super::fixture::{Fixture, git};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use test_case::test_case;

#[test_case(false; "일반 push 성공 후 단일 tracking OID와 ahead behind를 갱신한다")]
#[test_case(true; "pushurl이 별도 저장소이면 그곳에만 push하고 tracking을 갱신한다")]
fn ordinary_push(separate_push_url: bool) {
    let f = Fixture::new();
    let push_remote = f.tmp.path().join("push.git");
    if separate_push_url {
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
                "config",
                "remote.origin.pushurl",
                push_remote.to_str().unwrap(),
            ],
        );
    }
    // Other configured push refspecs, mirror mode and tags remain out of scope.
    git(
        &f.local,
        &[
            "config",
            "remote.origin.push",
            "refs/heads/other:refs/heads/unwanted",
        ],
    );
    git(&f.local, &["config", "remote.origin.mirror", "true"]);
    let config = git(&f.local, &["config", "--local", "--list"]);
    f.add();
    let local = f.commit(&f.local, "local");
    f.success();
    assert_eq!(
        git(&f.local, &["rev-parse", "refs/remotes/origin/main"]),
        local
    );
    assert_eq!(
        git(
            &f.local,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]
        ),
        "0\t0"
    );
    assert_eq!(git(&f.local, &["rev-parse", "FETCH_HEAD"]), f.base);
    let destination = if separate_push_url {
        &push_remote
    } else {
        &f.remote
    };
    assert_eq!(git(destination, &["rev-parse", "refs/heads/main"]), local);
    assert!(
        git(
            destination,
            &["for-each-ref", "--format=%(refname)", "refs/heads/unwanted"]
        )
        .is_empty()
    );
    if separate_push_url {
        assert_eq!(git(&f.remote, &["rev-parse", "refs/heads/main"]), f.base);
    }
    assert_eq!(git(&f.local, &["remote"]), "origin");
    assert_eq!(git(&f.local, &["config", "--local", "--list"]), config);
    f.unchanged();
}

fn quote(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"))
}

fn script(f: &Fixture, path: &Path, body: &str) {
    assert!(
        path.starts_with(f.tmp.path()),
        "script writes must stay in the temporary fixture"
    );
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test_case((); "별도 pushurl과 사용자 receivepack 설정을 보존하고 영구 config를 바꾸지 않는다")]
fn receivepack(_: ()) {
    let f = Fixture::new();
    let remote = f.tmp.path().join("push.git");
    git(
        f.tmp.path(),
        &[
            "clone",
            "--bare",
            f.remote.to_str().unwrap(),
            remote.to_str().unwrap(),
        ],
    );
    let wrapper = f.tmp.path().join("receive-pack");
    let marker = f.tmp.path().join("received");
    script(
        &f,
        &wrapper,
        &format!(
            "printf invoked > {}\nexec git-receive-pack \"$@\"",
            quote(&marker)
        ),
    );
    git(
        &f.local,
        &["config", "remote.origin.pushurl", remote.to_str().unwrap()],
    );
    git(
        &f.local,
        &[
            "config",
            "remote.origin.receivepack",
            wrapper.to_str().unwrap(),
        ],
    );
    git(&f.local, &["config", "remote.origin.proxy", ""]);
    git(
        &f.local,
        &["config", "remote.origin.proxyAuthMethod", "basic"],
    );
    let config = git(&f.local, &["config", "--local", "--list"]);
    f.add();
    let local = f.commit(&f.local, "local");
    f.success();
    assert_eq!(fs::read_to_string(marker).unwrap(), "invoked");
    assert_eq!(git(&remote, &["rev-parse", "refs/heads/main"]), local);
    assert_eq!(git(&f.remote, &["rev-parse", "refs/heads/main"]), f.base);
    assert_eq!(git(&f.local, &["config", "--local", "--list"]), config);
    f.unchanged();
}

#[test_case("oid"; "push 중 OID 변경은 원격 성공을 진단하고 동시 추적값을 보존한다")]
#[test_case("symbolic"; "push 중 심볼릭 전환은 원격 성공을 진단하고 참조를 보존한다")]
#[test_case("config"; "push 중 refspec 변경은 원격 성공을 진단하고 추적값을 보존한다")]
fn concurrent_push(change: &str) {
    let f = Fixture::new();
    let interim = f.commit(&f.local, "interim");
    let local = f.commit(&f.local, "local");
    let action = match change {
        "oid" => format!("update-ref refs/remotes/origin/main {interim}"),
        "symbolic" => "symbolic-ref refs/remotes/origin/main refs/heads/other".into(),
        _ => "config remote.origin.fetch +refs/heads/*:refs/cache/*".into(),
    };
    script(
        &f,
        &f.remote.join("hooks/pre-receive"),
        &format!(
            "unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_QUARANTINE_PATH\ngit -C {} {action}",
            quote(&f.local)
        ),
    );
    f.add();
    let out = f.sync();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("remote push completed; local tracking:"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(git(&f.remote, &["rev-parse", "refs/heads/main"]), local);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), local);
    if change == "symbolic" {
        assert_eq!(
            git(&f.local, &["symbolic-ref", "refs/remotes/origin/main"]),
            "refs/heads/other"
        );
    } else {
        assert_eq!(
            git(&f.local, &["rev-parse", "refs/remotes/origin/main"]),
            if change == "oid" {
                interim
            } else {
                f.base.clone()
            }
        );
    }
    f.unchanged();
}

#[test_case((); "사용자 refspec으로 push하면 사용자 tracking만 갱신한다")]
fn custom_push(_: ()) {
    let f = Fixture::new();
    f.specs(&["+refs/heads/main:refs/cache/main"]);
    git(&f.local, &["update-ref", "refs/cache/main", &f.base]);
    f.add();
    let local = f.commit(&f.local, "local");
    f.success();
    assert_eq!(git(&f.local, &["rev-parse", "refs/cache/main"]), local);
    assert_eq!(
        git(&f.local, &["rev-parse", "refs/remotes/origin/main"]),
        f.base
    );
    assert_eq!(
        git(
            &f.local,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]
        ),
        "0\t0"
    );
    f.unchanged();
}

#[test_case("missing"; "매핑 없이 local commit을 push하면 원격만 갱신하고 기존 tracking을 보존한다")]
#[test_case("negative"; "negative 제외 상태에서 local commit을 push하면 기존 tracking을 보존한다")]
#[test_case("abbreviated"; "축약 source 상태에서 local commit을 push하면 매핑 없는 tracking을 보존한다")]
fn no_mapping_push(mode: &str) {
    let f = Fixture::new();
    match mode {
        "missing" => f.specs(&[]),
        "negative" => f.specs(&["+refs/heads/*:refs/remotes/origin/*", "^refs/heads/main"]),
        _ => f.specs(&["main:refs/remotes/custom/main"]),
    }
    f.add();
    let local = f.commit(&f.local, "local");
    f.success();
    assert_eq!(git(&f.remote, &["rev-parse", "refs/heads/main"]), local);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(&f.local, &["rev-parse", "FETCH_HEAD"]), f.base);
    assert_eq!(
        git(&f.local, &["rev-parse", "refs/remotes/origin/main"]),
        f.base
    );
    assert!(
        git(
            &f.local,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/remotes/custom/"
            ]
        )
        .is_empty()
    );
    f.unchanged();
}

#[test_case(false; "pre-push hook은 임시 alias와 pinned URL 및 명시적 커밋을 받고 push를 허용한다")]
#[test_case(true; "pre-push hook이 거부하면 원격과 tracking OID를 보존한다")]
fn pre_push_hook(reject: bool) {
    let f = Fixture::new();
    let arguments = f.tmp.path().join("hook-arguments");
    let input = f.tmp.path().join("hook-input");
    script(
        &f,
        &f.local.join(".git/hooks/pre-push"),
        &format!(
            "printf '%s\\n' \"$1\" \"$2\" > {}\ncat > {}\nexit {}",
            quote(&arguments),
            quote(&input),
            u8::from(reject)
        ),
    );
    f.add();
    let local = f.commit(&f.local, "local");
    let out = f.sync();
    assert_eq!(out.status.success(), !reject);
    let arguments = fs::read_to_string(arguments).unwrap();
    let mut lines = arguments.lines();
    assert!(lines.next().unwrap().starts_with("gmm-push-"));
    assert_eq!(lines.next().unwrap(), f.remote.to_str().unwrap());
    assert!(lines.next().is_none());
    let input = fs::read_to_string(input).unwrap();
    let fields = input.split_whitespace().collect::<Vec<_>>();
    assert_eq!(
        fields,
        [
            local.as_str(),
            local.as_str(),
            "refs/heads/main",
            f.base.as_str()
        ]
    );
    let expected = if reject { &f.base } else { &local };
    assert_eq!(
        git(&f.remote, &["rev-parse", "refs/heads/main"]),
        expected.as_str()
    );
    assert_eq!(
        git(&f.local, &["rev-parse", "refs/remotes/origin/main"]),
        expected.as_str()
    );
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(&f.local, &["remote"]), "origin");
    f.unchanged();
}
