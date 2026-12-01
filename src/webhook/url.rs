use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

/// 안전한 HTTPS 또는 리터럴 루프백 HTTP URL에 사용할 curl 프로토콜 제한을 반환한다.
/// 금지 문자, 빈 호스트 또는 허용되지 않은 스킴은 오류로 반환한다.
pub(super) fn allowed_protocol(url: &str) -> Result<&'static str, &'static str> {
    if url
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '"' | '\\'))
    {
        return Err("webhook URL contains an invalid character");
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("webhook URL must use HTTPS or loopback HTTP");
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err("webhook URL has no host");
    }
    if scheme.eq_ignore_ascii_case("https") {
        return Ok("=https");
    }
    if scheme.eq_ignore_ascii_case("http") && is_literal_loopback(authority) {
        return Ok("=http");
    }
    Err("webhook URL must use HTTPS or loopback HTTP")
}

/// 호스트 부분이 포트를 선택적으로 포함한 리터럴 루프백 주소인지 확인한다.
fn is_literal_loopback(authority: &str) -> bool {
    // 리터럴 주소만 허용해 호스트 이름 해석과 curl의 IPv4 축약 표기를 피한다.
    authority
        .parse::<SocketAddr>()
        .is_ok_and(|addr| addr.ip().is_loopback())
        || authority
            .parse::<Ipv4Addr>()
            .is_ok_and(|addr| addr.is_loopback())
        || authority
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .and_then(|host| host.parse::<Ipv6Addr>().ok())
            .is_some_and(|addr| addr.is_loopback())
}

#[cfg(test)]
#[path = "url.spec.rs"]
mod tests;
