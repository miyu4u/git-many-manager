use super::*;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use test_case::test_case;

// Hermes가 수정한 파일 내용을 결과로 수집하는지 확인한다.
#[test_case("resolved"; "해결된 파일 내용을 반환한다")]
fn send_returns_resolved_file(expected: &str) {
    let bin_dir = tempfile::tempdir().unwrap();
    let executable = bin_dir.path().join("fake-hermes");

    fs::write(&executable, "#!/bin/sh\nprintf 'resolved' > conflict.txt\n").unwrap();

    fs::set_permissions(&executable, PermissionsExt::from_mode(0o755)).unwrap();

    let agent = HermesAgentCLI::new(executable);

    let request = ResolveRequest {
        prompt: "Resolve the conflict".to_string(),
        files: vec![ConflictFile {
            path: PathBuf::from("conflict.txt"),
            content: "conflict_content".to_string(),
        }],
        timeout: Duration::from_secs(3),
    };

    let result = agent.send(&request).unwrap();

    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files[0].path, PathBuf::from("conflict.txt"));
    assert_eq!(result.files[0].content, expected);
}

// 공통 실행 인자와 요청 프롬프트가 Hermes에 전달되는지 확인한다.
#[test_case((); "공통 Hermes 실행 인자와 요청에 담긴 프롬프트를 전달한다")]
fn send_uses_shared_hermes_arguments_and_request_prompt(_: ()) {
    let bin_dir = tempfile::tempdir().unwrap();
    let executable = bin_dir.path().join("fake hermes");
    fs::write(
        &executable,
        r#"#!/bin/sh
[ "$#" -eq 13 ] || exit 10
[ "$1" = chat ] && [ "$2" = --oneshot ] && [ "$3" = --quiet ] && [ "$4" = --cli ] || exit 11
[ "$5" = --in ] && [ "$(cd "$6" && pwd -P)" = "$(pwd -P)" ] && [ "$7" = --ignore-rules ] || exit 12
shift 7
[ "$1" = -t ] && [ "$2" = file ] && [ "$3" = --max-turns ] && [ "$4" = 12 ] || exit 13
[ "$5" = -q ] && [ "$6" = "custom prompt with spaces" ] || exit 14
printf resolved > nested/conflict.txt
"#,
    )
    .unwrap();
    fs::set_permissions(&executable, PermissionsExt::from_mode(0o755)).unwrap();
    let agent = HermesAgentCLI::new(executable);
    let request = ResolveRequest {
        prompt: "custom prompt with spaces".into(),
        files: vec![ConflictFile {
            path: "nested/conflict.txt".into(),
            content: "original".into(),
        }],
        timeout: Duration::from_secs(3),
    };
    let result = agent.resolve(&request).unwrap();
    assert_eq!(result.files[0].content, "resolved");
}

// 시간 초과 시 진단을 반환하고 후손 프로세스도 종료하는지 확인한다.
#[test_case((); "시간 초과를 보고하고 후손 프로세스까지 종료한다")]
fn send_reports_timeout_and_terminates_descendants(_: ()) {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("fake-hermes");
    let marker = dir.path().join("descendant-survived");
    fs::write(
        &executable,
        format!(
            "#!/bin/sh\n(sleep 0.5; touch '{}') &\nwait\n",
            marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&executable, PermissionsExt::from_mode(0o755)).unwrap();
    let agent = HermesAgentCLI::new(executable);
    let request = ResolveRequest {
        prompt: String::new(),
        files: vec![],
        timeout: Duration::from_millis(100),
    };
    let error = match agent.send(&request) {
        Ok(_) => panic!("expected a timeout"),
        Err(error) => error,
    };
    assert!(error.contains("hermes timed out"), "{error}");
    std::thread::sleep(Duration::from_millis(700));
    assert!(!marker.exists(), "descendant survived timeout");
}
