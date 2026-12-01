use super::check_response;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use test_case::test_case;

// curl 종료 상태와 HTTP 응답의 성공 범위 및 잘못된 출력을 검증한다.
#[test_case(0, b"200", None; "성공 범위의 시작인 HTTP 200을 받아들인다")]
#[test_case(0, b"299", None; "성공 범위의 끝인 HTTP 299를 받아들인다")]
#[test_case(0, b"199", Some("webhook returned HTTP 199"); "성공 범위 직전의 상태를 거부한다")]
#[test_case(0, b"300", Some("webhook returned HTTP 300"); "리다이렉션을 전송 성공으로 처리하지 않는다")]
#[test_case(0, b"200\n", Some("webhook curl returned no valid HTTP status"); "세 자리 상태 코드 뒤의 추가 출력을 거부한다")]
#[test_case(7, b"204", Some("webhook curl exited with code 7"); "HTTP 성공 코드가 있어도 curl 종료 실패를 우선한다")]
fn delivery_result(exit_code: i32, output: &[u8], error: Option<&str>) {
    let result = check_response(ExitStatus::from_raw(exit_code << 8), output);
    assert_eq!(result, error.map_or(Ok(()), |message| Err(message.into())));
}
