use super::*;
use test_case::test_case;

#[test_case((); "정상 종료 시 표준 출력을 닫은 후손도 종료하고 원래 종료 상태를 보존한다")]
fn successful_capture_cleans_group(_: ()) {
    let scratch = tempfile::tempdir().unwrap();
    let marker = scratch.path().join("survived");
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        r#"(exec >/dev/null; sleep 1; printf survived > "$1") & printf ok; exit 23"#,
        "fixture",
    ]);
    command.arg(&marker);
    let (status, bytes) = capture_bounded(&mut command, Duration::from_secs(3), 2).unwrap();
    assert_eq!(status.code(), Some(23));
    assert_eq!(bytes, b"ok");
    thread::sleep(Duration::from_millis(1200));
    assert!(!marker.exists());
}

#[test_case((); "출력 한도를 초과한 프로세스를 중단하고 원인을 반환한다")]
fn capture_stops_at_limit(_: ()) {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "printf 12345; sleep 30"]);
    assert_eq!(
        capture_bounded(&mut command, Duration::from_secs(3), 4).unwrap_err(),
        "output_limit"
    );
}

#[test_case((); "단일 프로세스의 정상 종료 상태와 출력을 반환한다")]
fn successful_capture_without_descendants(_: ()) {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "printf ok"]);
    let (status, bytes) = capture_bounded(&mut command, Duration::from_secs(3), 2).unwrap();
    assert!(status.success());
    assert_eq!(bytes, b"ok");
}
