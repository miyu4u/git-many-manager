use crate::{
    config::{BAD_CONFIG, BAD_MANIFEST, BAD_RELATIVE, BAD_URL},
    git::{endpoint, git, local_endpoint, run},
};
use std::{borrow::Cow, net::Ipv6Addr, path::Path, str};

/// 커밋된 선언과 재작성 규칙으로 계산한 주소가 자식의 fetch 주소와 같은지 확인한다.
///
/// # Errors
/// 설정이나 주소 형식이 유효하지 않거나 실제 주소가 선언과 다르면 오류를 반환한다.
pub(crate) fn verify(
    parent: &Path,
    parent_remote: &str,
    rel: &Path,
    child: &Path,
    child_remote: &str,
) -> Result<(), String> {
    // Reading a missing blob in a promisor repository can trigger a lazy fetch.
    let (status, config) = run(
        parent,
        "submodule URL configuration",
        &[
            "config",
            "--includes",
            "--null",
            "--get-regexp",
            r"^(url\..*\.insteadof|extensions\.partialclone|remote\..*\.promisor)$",
        ],
    )?;
    let rules = if status.success() {
        config_text(&config, BAD_CONFIG)?
    } else if status.code() == Some(1) && config.is_empty() {
        ""
    } else {
        return Err(BAD_CONFIG.into());
    };
    for record in rules.split_terminator('\0') {
        let (key, _) = record.split_once('\n').ok_or(BAD_CONFIG)?;
        if !key.starts_with("url.") {
            return Err(
                "submodule URL: parent has promisor configuration; cannot read blob offline".into(),
            );
        }
    }

    let manifest = git(
        parent,
        "committed .gitmodules",
        &[
            "config",
            "--blob",
            "HEAD:.gitmodules",
            "--null",
            "--get-regexp",
            r"^submodule\..*\.(path|url)$",
        ],
    )?;
    let declared = declared_url(&manifest, rel.to_str().ok_or(BAD_MANIFEST)?)?;
    let parent_url = endpoint(parent, parent_remote, false)?;
    let base = location(&parent_url)?;
    let resolved = if declared.starts_with("./") || declared.starts_with("../") {
        Cow::Owned(resolve_relative(base, declared)?)
    } else {
        Cow::Borrowed(declared)
    };
    location(&resolved)?;
    let expected = rewrite(&resolved, rules)?;
    let actual = endpoint(child, child_remote, false)?;
    let same = match (location(&expected)?.local, location(&actual)?.local) {
        (true, true) => {
            let expected = local_endpoint(parent, &expected)?.ok_or(BAD_URL)?;
            let actual = local_endpoint(child, &actual)?.ok_or(BAD_URL)?;
            expected == actual
        }
        (false, false) => expected.as_ref() == actual.as_str(),
        _ => false,
    };
    if !same {
        return Err(
            "submodule URL: child fetch endpoint differs from the committed declaration".into(),
        );
    }
    Ok(())
}

/// NUL로 끝나는 UTF-8 Git 설정 출력을 검증하고 종료 문자를 제거한다.
fn config_text<'a>(output: &'a [u8], error: &'static str) -> Result<&'a str, &'static str> {
    str::from_utf8(output)
        .ok()
        .and_then(|text| text.strip_suffix('\0'))
        .ok_or(error)
}

/// gitlink 경로에 정확히 하나 대응하는 선언 섹션에서 URL을 찾는다.
fn declared_url<'a>(output: &'a [u8], rel: &str) -> Result<&'a str, &'static str> {
    let records = config_text(output, BAD_MANIFEST)?.split('\0');
    let mut section = None;
    for record in records.clone() {
        let (key, value) = record.split_once('\n').ok_or(BAD_MANIFEST)?;
        let (name, field) = key.rsplit_once('.').ok_or(BAD_MANIFEST)?;
        if !name
            .strip_prefix("submodule.")
            .is_some_and(|name| !name.is_empty())
            || key.chars().chain(value.chars()).any(char::is_control)
            || !matches!(field, "path" | "url")
            || field == "path" && !plain_components(value)
        {
            return Err(BAD_MANIFEST);
        }
        if field == "path" && value == rel && section.replace(name).is_some() {
            return Err("submodule URL: multiple declarations match the gitlink path");
        }
    }
    let section =
        section.ok_or("submodule URL: gitlink path missing from committed .gitmodules")?;
    let mut path_seen = false;
    let mut url = None;
    for record in records.filter_map(|record| record.strip_prefix(section)?.strip_prefix('.')) {
        if record.starts_with("path\n") {
            if path_seen {
                return Err("submodule URL: duplicate path in matching declaration");
            }
            path_seen = true;
        } else if let Some(value) = record.strip_prefix("url\n")
            && url.replace(value).is_some()
        {
            return Err("submodule URL: duplicate URL in matching declaration");
        }
    }
    url.ok_or("submodule URL: URL missing from matching declaration")
}

/// 가장 긴 접두사 재작성 규칙을 한 번 적용하고 모호한 동률을 거부한다.
fn rewrite<'a>(url: &'a str, rules: &str) -> Result<Cow<'a, str>, &'static str> {
    // Match Git's single longest-prefix rewrite without treating the URL as a remote name.
    let mut best = None::<(&str, &str)>;
    let mut tied = false;
    for record in rules.split_terminator('\0') {
        let (key, prefix) = record.split_once('\n').ok_or(BAD_CONFIG)?;
        let base = key
            .strip_prefix("url.")
            .and_then(|key| key.strip_suffix(".insteadof"))
            .ok_or(BAD_CONFIG)?;
        if !url.starts_with(prefix) {
            continue;
        }
        match best {
            Some((_, previous)) if previous.len() > prefix.len() => {}
            Some((other, previous)) if previous.len() == prefix.len() => tied |= base != other,
            _ => {
                best = Some((base, prefix));
                tied = false;
            }
        }
    }
    if tied {
        return Err("submodule URL: ambiguous URL rewrite");
    }
    Ok(match best {
        Some((base, prefix)) if base != prefix => {
            Cow::Owned(format!("{base}{}", &url[prefix.len()..]))
        }
        _ => Cow::Borrowed(url),
    })
}

struct Location<'a> {
    prefix: &'a str,
    path: &'a str,
    local: bool,
}

/// 허용된 로컬 또는 네트워크 주소를 접두사와 경로로 분리한다.
fn location(url: &str) -> Result<Location<'_>, &'static str> {
    if url.is_empty()
        || url.starts_with(['-', '~'])
        || url.chars().any(|ch| ch.is_control() || ch == '\\')
    {
        return Err(BAD_URL);
    }
    let (path, local) = if let Some((scheme, rest)) = url.split_once("://") {
        if scheme == "file" {
            let path = rest
                .strip_prefix("localhost")
                .filter(|path| path.starts_with('/'))
                .unwrap_or(rest);
            if !path.starts_with('/') || path.contains(['%', '?', '#']) {
                return Err(BAD_URL);
            }
            (path, true)
        } else {
            let end = rest.find('/').unwrap_or(rest.len());
            if !matches!(scheme, "http" | "https" | "ssh" | "git")
                || !plain_network(url)
                || !authority(&rest[..end], scheme == "ssh", true)
            {
                return Err(BAD_URL);
            }
            (&rest[end..], false)
        }
    } else if let Some(colon) = url.find(['/', ':']).filter(|&i| url.as_bytes()[i] == b':') {
        let path = &url[colon + 1..];
        if path.is_empty()
            || path.starts_with('-')
            || url.contains("::")
            || !plain_network(url)
            || !authority(&url[..colon], true, false)
        {
            return Err(BAD_URL);
        }
        (path, false)
    } else {
        (url, true)
    };
    Ok(Location {
        prefix: &url[..url.len() - path.len()],
        path,
        local,
    })
}

/// 네트워크 주소에 인코딩, 쿼리, 조각 또는 공백이 없는지 확인한다.
fn plain_network(url: &str) -> bool {
    !url.contains(['%', '?', '#']) && !url.chars().any(char::is_whitespace)
}

/// 호스트 또는 사용자 이름이 허용된 ASCII 문자로 구성되는지 확인한다.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// 사용자와 포트 허용 여부에 따라 호스트 권한부를 검증한다.
fn authority(mut host: &str, allow_user: bool, allow_port: bool) -> bool {
    if let Some((user, rest)) = host.split_once('@') {
        if !allow_user || !plain_name(user) {
            return false;
        }
        host = rest;
    }
    let valid_port = |port: &str| {
        allow_port
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|port| port != 0)
    };
    if let Some(ip) = host.strip_prefix('[') {
        return ip.split_once(']').is_some_and(|(ip, suffix)| {
            ip.parse::<Ipv6Addr>().is_ok()
                && (suffix.is_empty() || suffix.strip_prefix(':').is_some_and(valid_port))
        });
    }
    match host.split_once(':') {
        Some((name, port)) => plain_name(name) && valid_port(port),
        None => plain_name(host),
    }
}

/// 경로에 빈 구성 요소나 점 경로가 없는지 확인한다.
fn plain_components(path: &str) -> bool {
    path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// 부모 저장소 주소를 디렉터리로 취급해 상대 URL을 해석한다.
fn resolve_relative(base: Location<'_>, mut tail: &str) -> Result<String, &'static str> {
    let (root, path) = base
        .path
        .strip_prefix('/')
        .map_or(("", base.path), |path| ("/", path));
    let mut dirs = path.strip_suffix('/').unwrap_or(path);
    if !plain_components(dirs)
        || base.local && root.is_empty()
        || base.prefix.ends_with(':') && path.contains(':')
    {
        return Err(BAD_RELATIVE);
    }
    loop {
        if let Some(rest) = tail.strip_prefix("../") {
            if dirs.is_empty() {
                return Err(BAD_RELATIVE);
            }
            dirs = dirs.rsplit_once('/').map_or("", |(parent, _)| parent);
            tail = rest;
        } else if let Some(rest) = tail.strip_prefix("./") {
            tail = rest;
        } else {
            break;
        }
    }
    let tail = tail.strip_suffix('/').unwrap_or(tail);
    if !plain_components(tail) {
        return Err(BAD_RELATIVE);
    }
    let sep = if dirs.is_empty() { "" } else { "/" };
    Ok(format!("{}{root}{dirs}{sep}{tail}", base.prefix))
}

#[cfg(test)]
#[path = "module_urls.spec.rs"]
mod tests;
