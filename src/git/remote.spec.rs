use super::{git, line, local_endpoint, push_config};
use std::{fs, path::Path};
use test_case::test_case;

// 상대 로컬 원격 경로가 저장소 루트 기준 정규 경로로 해석되는지 확인한다.
#[test_case("remote.git"; "저장소를 기준으로 상대 경로를 해석한다")]
#[test_case("./remote.git"; "상대 경로의 현재 디렉토리 표기를 정규화한다")]
fn local_path(url: &str) {
    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("remote.git");
    fs::create_dir(&remote).unwrap();
    assert_eq!(
        local_endpoint(root.path(), url).unwrap(),
        Some(remote.canonicalize().unwrap())
    );
}

// HTTPS 및 SCP 형식 SSH 주소가 로컬 경로로 취급되지 않는지 확인한다.
#[test_case("https://example.org/repo.git"; "HTTPS 원격 주소를 로컬 경로로 해석하지 않는다")]
#[test_case("git@example.org:repo.git"; "SCP 형식의 SSH 원격 주소를 로컬 경로로 해석하지 않는다")]
fn network_endpoint(url: &str) {
    assert_eq!(local_endpoint(Path::new("."), url).unwrap(), None);
}

#[test_case("receivepack", "/private/receive-pack"; "receivepack 설정은 임시 remote에 그대로 전달한다")]
#[test_case("proxy", "http://proxy.invalid:1234"; "proxy 설정은 임시 remote에 그대로 전달한다")]
#[test_case("proxy", ""; "빈 proxy 설정도 임시 remote에 전달한다")]
#[test_case("proxyAuthMethod", "digest"; "proxy 인증 방식은 임시 remote에 그대로 전달한다")]
fn transport_config(field: &str, value: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, "fixture", &["init"]).unwrap();
    let key = format!("remote.origin.{field}");
    git(root, "fixture", &["config", &key, value]).unwrap();
    let (alias, options) = push_config(root, "origin", "https://example.invalid/repo").unwrap();
    let copied = format!("remote.{alias}.{field}");
    let mut args = options.iter().map(String::as_str).collect::<Vec<_>>();
    args.extend(["config", "--get", &copied]);
    assert_eq!(
        git(root, "fixture", &args).unwrap(),
        format!("{value}\n").as_bytes()
    );
    assert!(line(root, "fixture", &["remote"]).unwrap() == "origin");
    assert!(git(root, "fixture", &["config", "--get", &copied]).is_err());
}

#[test_case((); "remote vcs helper 설정은 URL 형태와 관계없이 push 전에 거부한다")]
fn unsupported_helper(_: ()) {
    let tmp = tempfile::tempdir().unwrap();
    git(tmp.path(), "fixture", &["init"]).unwrap();
    git(
        tmp.path(),
        "fixture",
        &["config", "remote.origin.vcs", "custom"],
    )
    .unwrap();
    assert!(push_config(tmp.path(), "origin", "https://example.invalid/repo").is_err());
}
