use super::parse;
use test_case::test_case;

#[test_case(r#"{"title":"설정 추가","body":"두 줄을 추가합니다.\n\n변경 근거를 남깁니다."}"#, true; "한글 제목과 여러 문단 본문을 보존한다")]
#[test_case(r#"{"title":"message\nline","body":"body"}"#, false; "여러 줄 제목을 거부한다")]
#[test_case(r#"{"title":"message","body":"Recovery-Token: x"}"#, false; "시스템 키를 거부한다")]
#[test_case(r#"{"title":"message","body":"\u0000"}"#, false; "제어 문자를 거부한다")]
#[test_case(r#"{"title":"message","body":"body","extra":1}"#, false; "알 수 없는 필드를 거부한다")]
fn validates(input: &str, valid: bool) {
    assert_eq!(parse(input.as_bytes()).is_ok(), valid);
}
