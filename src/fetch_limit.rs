use crate::{
    config::{FETCH_CAPACITY_POLL_INTERVAL, FETCH_CAPACITY_TIMEOUT},
    state::Store,
};
use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    net::Ipv6Addr,
    thread,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
#[path = "fetch_limit.spec.rs"]
mod tests;

/// 네트워크 주소에서 포트와 사용자를 제외한 호스트를 정규화한다.
fn hostname(url: &str) -> Result<String, String> {
    let authority = if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(scheme, "http" | "https" | "ssh" | "git") {
            return Err("fetch limit: unsupported protocol".into());
        }
        rest.split(['/', '?', '#']).next().unwrap_or_default()
    } else {
        // SCP의 IPv6 주소는 대괄호 밖의 콜론이 경로 구분자다.
        let mut bracketed = false;
        let separator = url
            .char_indices()
            .find_map(|(index, ch)| match ch {
                '[' => {
                    bracketed = true;
                    None
                }
                ']' => {
                    bracketed = false;
                    None
                }
                ':' if !bracketed => Some(index),
                _ => None,
            })
            .ok_or("fetch limit: invalid SCP address")?;
        &url[..separator]
    };
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        let (host, suffix) = rest
            .split_once(']')
            .ok_or("fetch limit: invalid IPv6 host")?;
        if !suffix.is_empty() && (!suffix.starts_with(':') || suffix[1..].parse::<u16>().is_err()) {
            return Err("fetch limit: invalid port".into());
        }
        return host
            .parse::<Ipv6Addr>()
            .map(|ip| ip.to_string())
            .map_err(|_| "fetch limit: invalid IPv6 host".into());
    } else if let Some((host, port)) = host_port.split_once(':') {
        if port.parse::<u16>().is_err() {
            return Err("fetch limit: invalid port".into());
        }
        host
    } else {
        host_port
    };
    let host = host.trim_end_matches('.');
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err("fetch limit: invalid hostname".into());
    }
    Ok(host.to_ascii_lowercase())
}

/// 버전이나 플랫폼에 무관한 128비트 FNV-1a 지문을 사용한다.
fn key(host: &str) -> String {
    let mut hash = 0x6c62272e07bb014262b821756295c58du128;
    for byte in host.bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
    }
    format!("fetch-{hash:032x}")
}

/// 잠금 핸들의 수명 동안 동시 가져오기 슬롯을 점유한다.
pub(crate) struct Permit {
    _slot: File,
}

/// 상태 디렉터리를 공유하는 프로세스 사이에서 호스트별 슬롯과 시작 간격을 확보한다.
///
/// # Errors
/// 호스트 주소, 잠금, 기록된 시작 시각이 잘못되었거나 대기가 제한 시간을 넘으면 실패한다.
pub(crate) fn acquire(store: &Store, url: &str) -> Result<Permit, String> {
    let host = hostname(url)?;
    let prefix = key(&host);
    let policy = store.fetch_policy();
    let deadline = Instant::now() + FETCH_CAPACITY_TIMEOUT;
    loop {
        crate::runtime::shutdown::check()?;
        if let Some(gate) = store.lock(&format!("{prefix}-gate"))? {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| "fetch limit: system clock is before epoch")?
                .as_millis();
            let path = store.root().join(format!("{prefix}.timestamp"));
            let last = match fs::read_to_string(&path) {
                Ok(text) => {
                    let value = text
                        .strip_suffix('\n')
                        .ok_or("fetch limit: corrupt timestamp")?;
                    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                        return Err("fetch limit: corrupt timestamp".into());
                    }
                    Some(
                        value
                            .parse::<u128>()
                            .map_err(|_| "fetch limit: corrupt timestamp")?,
                    )
                }
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => return Err(format!("fetch limit: timestamp read failed: {e}")),
            };
            if last.is_some_and(|last| now < last) {
                return Err("fetch limit: system clock moved backwards".into());
            }
            let ready = last.is_none_or(|last| now - last >= u128::from(policy.min_interval_ms));
            if ready {
                for index in 0..policy.max_concurrent {
                    if let Some(slot) = store.lock(&format!("{prefix}-slot-{index}"))? {
                        let mut tmp = tempfile::NamedTempFile::new_in(store.root())
                            .map_err(|e| format!("fetch limit: timestamp create failed: {e}"))?;
                        writeln!(tmp, "{now}")
                            .and_then(|_| tmp.as_file().sync_all())
                            .map_err(|e| format!("fetch limit: timestamp write failed: {e}"))?;
                        tmp.persist(&path).map_err(|e| {
                            format!("fetch limit: timestamp replace failed: {}", e.error)
                        })?;
                        File::open(store.root())
                            .and_then(|dir| dir.sync_all())
                            .map_err(|e| format!("fetch limit: timestamp sync failed: {e}"))?;
                        drop(gate);
                        return Ok(Permit { _slot: slot });
                    }
                }
            }
            drop(gate);
        }
        if Instant::now() >= deadline {
            return Err("fetch limit: timed out waiting for host capacity".into());
        }
        thread::sleep(FETCH_CAPACITY_POLL_INTERVAL);
    }
}
