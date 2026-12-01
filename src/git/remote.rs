use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use super::{
    command::{git, line, run, terminated},
    worktree::{Target, commit_at, head, idle, oid, validate},
};
use crate::{Repo, state::Store};

#[path = "tracking.rs"]
mod tracking;
use tracking::Tracking;
pub(crate) use tracking::tracking_destination;

#[cfg(test)]
#[path = "remote.spec.rs"]
mod tests;

/// 원격의 가져오기 또는 푸시 URL 하나를 조회한다.
///
/// # Errors
/// Git 조회가 실패하거나 URL이 제어 문자 또는 지원하지 않는 원격 도우미 형식이면 오류를 반환한다.
pub(crate) fn endpoint(root: &Path, remote: &str, push: bool) -> Result<String, String> {
    let mut args = vec!["remote", "get-url", "--all"];
    if push {
        args.push("--push");
    }
    args.extend(["--", remote]);
    let url = line(root, "remote endpoint", &args)?;
    if url.chars().any(char::is_control) || url.contains("::") && !url.contains("://") {
        return Err("remote endpoint: expected one supported URL for each direction".into());
    }
    Ok(url)
}

/// 로컬 원격 주소를 정규 경로로 해석하고 네트워크 주소에는 `None`을 반환한다.
///
/// # Errors
/// 지원하지 않는 URL, 자격 증명이 포함된 HTTP URL 또는 해석할 수 없는 로컬 경로면 오류를 반환한다.
pub(crate) fn local_endpoint(root: &Path, url: &str) -> Result<Option<PathBuf>, String> {
    let path = if let Some((scheme, rest)) = url.split_once("://") {
        match scheme {
            "file" => {
                let path = rest
                    .strip_prefix("localhost")
                    .filter(|path| path.starts_with('/'))
                    .unwrap_or(rest);
                if !path.starts_with('/') || path.contains('%') {
                    return Err("remote endpoint: use an absolute, unescaped local file URL".into());
                }
                path
            }
            "http" | "https" => {
                let authority = rest.split('/').next().unwrap_or_default();
                if authority.contains('@') || rest.contains(['?', '#']) {
                    return Err("remote endpoint: keep HTTP credentials out of URLs".into());
                }
                return Ok(None);
            }
            "git" | "ssh" => return Ok(None),
            _ => return Err("remote endpoint: unsupported protocol".into()),
        }
    } else if url.split('/').next().is_some_and(|head| head.contains(':')) {
        return Ok(None); // SCP-style SSH address.
    } else {
        url
    };
    fs::canonicalize(root.join(path))
        .map(Some)
        .map_err(|_| "remote endpoint: local path cannot be resolved".into())
}

/// 양방향 원격 URL과 로컬 경로 해석 결과의 Git blob 지문을 만든다.
///
/// # Errors
/// 원격 주소 조회, 임시 파일 작성 또는 지문 계산에 실패하면 오류를 반환한다.
pub(crate) fn pin_endpoints(root: &Path, remote: &str) -> Result<String, String> {
    // Persist only a Git blob fingerprint, not URLs. Local endpoint resolutions are
    // part of the comparison so retargeting a symlink also invalidates registration.
    let mut input = tempfile::NamedTempFile::new()
        .map_err(|_| "remote endpoint: could not create private fingerprint input")?;
    for push in [false, true] {
        let url = endpoint(root, remote, push)?;
        let local = local_endpoint(root, &url)?;
        let file = input.as_file_mut();
        file.write_all(url.as_bytes())
            .and_then(|_| file.write_all(&[0]))
            .and_then(|_| {
                if let Some(path) = local {
                    file.write_all(path.as_os_str().as_encoded_bytes())
                } else {
                    Ok(())
                }
            })
            .and_then(|_| file.write_all(&[0]))
            .map_err(|_| "remote endpoint: could not prepare fingerprint input")?;
    }
    let source = std::path::absolute(input.path())
        .map_err(|_| "remote endpoint: could not resolve fingerprint input path")?;
    let source = source
        .to_str()
        .ok_or("remote endpoint: fingerprint path is not UTF-8")?;
    line(
        root,
        "remote endpoint fingerprint",
        &["hash-object", "--no-filters", "--", source],
    )
}

pub(crate) enum PushError {
    Preflight(String),
    Transfer(String),
}

impl From<PushError> for String {
    fn from(error: PushError) -> Self {
        match error {
            PushError::Preflight(message) | PushError::Transfer(message) => message,
        }
    }
}

// A process-only named remote prevents Git from matching the URL to the original
// remote and updating its tracking refs outside our CAS.
fn push_config(root: &Path, remote: &str, url: &str) -> Result<(String, Vec<String>), String> {
    let unique = tempfile::Builder::new()
        .prefix("gmm-push-")
        .tempfile()
        .map_err(|_| "push: could not allocate private remote alias")?;
    let alias = unique
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("push: invalid private remote alias")?
        .to_owned();
    let remotes = git(root, "push remote aliases", &["remote"])?;
    if remotes
        .split(|b| *b == b'\n')
        .any(|name| name == alias.as_bytes())
    {
        return Err("push: private remote alias collision".into());
    }
    let mut options = vec![
        "-c".into(),
        format!("remote.{alias}.url={url}"),
        "-c".into(),
        format!("remote.{alias}.pushurl={url}"),
    ];
    for field in ["vcs", "receivepack", "proxy", "proxyAuthMethod"] {
        let key = format!("remote.{remote}.{field}");
        let (status, output) = run(
            root,
            "push transport configuration",
            &["config", "--get", &key],
        )?;
        if status.code() == Some(1) {
            continue;
        }
        if !status.success() {
            return Err("push: could not read transport configuration".into());
        }
        if field == "vcs" {
            return Err("push: unsupported remote helper configuration".into());
        }
        let value = if output == b"\n" {
            String::new() // An empty remote proxy explicitly disables proxying.
        } else {
            terminated(output, b'\n', "push transport configuration")?
        };
        options.extend(["-c".into(), format!("remote.{alias}.{field}={value}")]);
    }
    options.extend(["-c".into(), format!("remote.{alias}.mirror=false")]);
    Ok((alias, options))
}

/// `repo`의 HEAD가 `commit`과 같음을 검증하고 지정된 업스트림에 푸시한다.
/// 성공하면 유효 fetch 매핑의 단일 tracking ref도 관측한 커밋으로 갱신한다.
///
/// # Errors
/// 대상, HEAD, refspec 검증 오류는 `Preflight`, 전송 오류는 `Transfer`로 반환한다.
/// 전송 성공 뒤 tracking CAS 등이 실패하면 `remote push completed; local tracking:`
/// 진단을 포함한 `Transfer`를 반환하며 이미 완료된 원격 푸시를 되돌리지 않는다.
pub(crate) fn push(repo: &Repo, commit: &str) -> Result<(), PushError> {
    let root = validate(repo).map_err(PushError::Preflight)?;
    idle(root).map_err(PushError::Preflight)?;
    if !oid(commit) || head(root).map_err(PushError::Preflight)? != commit {
        return Err(PushError::Preflight(
            "push: HEAD is not the expected commit".into(),
        ));
    }
    let tracking = Tracking::prepare(root, &repo.target.remote, &repo.target.upstream)
        .map_err(PushError::Preflight)?;
    let url = endpoint(root, &repo.target.remote, true).map_err(PushError::Preflight)?;
    let (alias, options) =
        push_config(root, &repo.target.remote, &url).map_err(PushError::Preflight)?;
    validate(repo).map_err(PushError::Preflight)?;
    let refspec = format!("{commit}:{}", repo.target.upstream);
    let mut args: Vec<&str> = options.iter().map(String::as_str).collect();
    args.extend([
        "push",
        "--no-mirror",
        "--no-follow-tags",
        "--no-force",
        "--no-signed",
        "--recurse-submodules=no",
        "--",
        &alias,
        &refspec,
    ]);
    git(root, "push", &args).map_err(PushError::Transfer)?;
    tracking.update(root, commit).map_err(|error| {
        PushError::Transfer(format!("push: remote push completed; local {error}"))
    })?;
    Ok(())
}

/// `store`의 가져오기 제한을 적용해 `root`에서 `target` 업스트림을 가져온다.
/// 단일 tracking ref를 갱신하고 관측한 FETCH_HEAD 커밋 ID를 반환한다.
///
/// # Errors
/// refspec 매핑, 가져오기, 커밋 확인 또는 관측 tracking ref의 CAS 갱신이 실패하면 오류를 반환한다.
pub(crate) fn fetch_target(store: &Store, root: &Path, target: &Target) -> Result<String, String> {
    fetch(store, root, &target.remote, &target.upstream)
}

/// `store`의 제한을 적용해 `root`에서 `remote`의 `upstream`만 가져온다.
/// 유효 fetch 매핑이 있으면 단일 tracking ref를 갱신하고 FETCH_HEAD 커밋 ID를 반환한다.
///
/// # Errors
/// refspec이 잘못되거나 모호하거나 목적지가 허용되지 않으면 전송 전에 실패한다.
/// 원격 확인, Git 가져오기, FETCH_HEAD 커밋 확인, 비강제 rewrite 또는 관측 tracking
/// ref의 CAS 갱신 실패도 오류로 반환한다. 가져온 FETCH_HEAD는 tracking 실패에도 유지된다.
pub(crate) fn fetch(
    store: &Store,
    root: &Path,
    remote: &str,
    upstream: &str,
) -> Result<String, String> {
    let tracking = Tracking::prepare(root, remote, upstream)?;
    let url = endpoint(root, remote, false)?;
    let _permit = if local_endpoint(root, &url)?.is_none() {
        Some(crate::fetch_limit::acquire(store, &url)?)
    } else {
        None
    };
    if endpoint(root, remote, false)? != url {
        return Err("fetch: remote endpoint changed while waiting".into());
    }
    git(
        root,
        "fetch",
        &[
            "fetch",
            "--no-tags",
            "--no-prune",
            "--no-prune-tags",
            "--no-recurse-submodules",
            "--refmap=",
            "--write-fetch-head",
            "--",
            remote,
            upstream,
        ],
    )?;
    let observed = commit_at(root, "fetch", "FETCH_HEAD^{commit}")?;
    tracking.update(root, &observed)?;
    Ok(observed)
}
