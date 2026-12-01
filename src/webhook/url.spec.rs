use super::allowed_protocol;
use test_case::test_case;

// HTTPS와 리터럴 루프백 HTTP의 프로토콜 제한을 확인한다.
#[test_case((); "HTTPS와 루프백 IP를 직접 지정한 HTTP URL을 허용한다")]
fn permits_https_and_literal_loopback_http(_: ()) {
    assert_eq!(
        allowed_protocol("https://example.org/hook?key=x"),
        Ok("=https")
    );
    assert_eq!(allowed_protocol("http://127.0.0.1:8123/hook"), Ok("=http"));
    assert_eq!(allowed_protocol("http://[::1]/hook"), Ok("=http"));
}

// 설정 주입 문자와 루프백이 아닌 HTTP URL을 거부하는지 확인한다.
#[test_case((); "설정 구문을 깨뜨리는 문자와 루프백 외 HTTP URL을 거부한다")]
fn rejects_config_injection_and_non_loopback_http(_: ()) {
    for url in [
        "https://example.org/hook\nurl = https://other.example/hook",
        "https://example.org/hook\"",
        "https://example.org/hook\\",
        "http://127.0.0.1.example.org/",
        "http://127.0.0.1:8123@example.org/",
        "http://[::1]@example.org/",
        "http://example.org/?host=127.0.0.1",
        "file:///tmp/hook",
    ] {
        assert!(allowed_protocol(url).is_err(), "accepted {url}");
    }
}
