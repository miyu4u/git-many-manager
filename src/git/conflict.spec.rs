use super::{conflict_entries, has_markers};
use crate::config::{CONFLICT_OURS, CONFLICT_THEIRS};
use test_case::test_case;

// 공통 조상 없이 양쪽에서 추가한 파일의 인덱스 단계를 확인한다.
#[test_case("dir/file with spaces.txt"; "공통 조상이 없는 파일에서도 양쪽 수정 단계를 경로별로 보존한다")]
fn add_add_conflict(path: &str) {
    let index = format!(
        "100644 {CONFLICT_THEIRS} 3\t{path}\0\
                         100755 {CONFLICT_OURS} 2\t{path}\0"
    );
    let entries = conflict_entries(index.as_bytes()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[path],
        [None, Some(CONFLICT_OURS), Some(CONFLICT_THEIRS)]
    );
}

// 중복 단계와 지원하지 않는 파일 또는 유효하지 않은 경로를 거부하는지 확인한다.
#[test_case("100644", "file.txt", "2", "resolve: duplicate unmerged stage"; "같은 파일의 단계가 중복된 인덱스를 거부한다")]
#[test_case("120000", "file.txt", "3", "resolve: only regular text-file conflicts are supported"; "심볼릭 링크의 충돌을 일반 텍스트 파일로 처리하지 않는다")]
#[test_case("100644", "../file.txt", "3", "resolve: unsafe conflict path"; "작업 트리 밖을 가리키는 충돌 경로를 거부한다")]
fn invalid_index(mode: &str, path: &str, stage: &str, expected: &str) {
    let index =
        format!("100644 {CONFLICT_OURS} 2\tfile.txt\0{mode} {CONFLICT_THEIRS} {stage}\t{path}\0");
    assert_eq!(conflict_entries(index.as_bytes()).unwrap_err(), expected);
}

// 지정된 너비와 마커 뒤 문자를 기준으로 충돌 마커를 판별한다.
#[test_case("resolved\n||||||||| base\n", 9, true; "지정된 너비의 공통 조상 마커를 감지한다")]
#[test_case("resolved\n=========\n", 9, true; "뒤에 설명이 없는 구분 마커도 감지한다")]
#[test_case("<<<<<<< heading\n", 9, false; "설정된 너비보다 짧은 기호를 충돌 마커로 보지 않는다")]
#[test_case(">>>>>>>>>suffix\n", 9, false; "마커 기호 뒤에 바로 문자가 붙은 줄은 일반 텍스트로 처리한다")]
fn conflict_markers(content: &str, size: usize, expected: bool) {
    assert_eq!(has_markers(content, size), expected);
}
