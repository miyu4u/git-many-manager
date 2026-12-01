use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use super::{
    command::{git, line},
    worktree::{Target, commit_at, head, idle, oid, validate},
};
use crate::{Repo, state::Store};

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

/// 등록된 작업 트리의 현재 커밋을 지정된 업스트림에 푸시한다.
///
/// # Errors
/// 대상과 HEAD 검증 오류를 Git 푸시 실행 오류와 구분하여 반환한다.
pub(crate) fn push(repo: &Repo, commit: &str) -> Result<(), PushError> {
    let root = validate(repo).map_err(PushError::Preflight)?;
    idle(root).map_err(PushError::Preflight)?;
    if !oid(commit) || head(root).map_err(PushError::Preflight)? != commit {
        return Err(PushError::Preflight(
            "push: HEAD is not the expected commit".into(),
        ));
    }
    let refspec = format!("{commit}:{}", repo.target.upstream);
    // Git applies the configured mirror flag after parsing --no-mirror.
    let no_mirror = format!("remote.{}.mirror=false", repo.target.remote);
    git(
        root,
        "push",
        &[
            "-c",
            &no_mirror,
            "push",
            "--no-mirror",
            "--no-follow-tags",
            "--no-force",
            "--no-signed",
            "--recurse-submodules=no",
            "--",
            &repo.target.remote,
            &refspec,
        ],
    )
    .map_err(PushError::Transfer)?;
    Ok(())
}

/// 등록된 대상의 업스트림을 가져와 커밋 ID를 반환한다.
///
/// # Errors
/// 가져오기 또는 가져온 커밋 확인에 실패하면 오류를 반환한다.
pub(crate) fn fetch_target(store: &Store, root: &Path, target: &Target) -> Result<String, String> {
    fetch(store, root, &target.remote, &target.upstream)
}

/// 지정한 업스트림만 가져오고 FETCH_HEAD의 커밋 ID를 반환한다.
///
/// # Errors
/// Git 가져오기 또는 FETCH_HEAD 커밋 확인에 실패하면 오류를 반환한다.
pub(crate) fn fetch(
    store: &Store,
    root: &Path,
    remote: &str,
    upstream: &str,
) -> Result<String, String> {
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
    commit_at(root, "fetch", "FETCH_HEAD^{commit}")
}
