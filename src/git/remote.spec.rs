use super::local_endpoint;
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
