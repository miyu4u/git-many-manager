use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use super::{
    command::git,
    worktree::{check_merge, oid, unmerged, validate},
};
use crate::{Repo, agents, config::AGENT_TIMEOUT};

#[cfg(test)]
#[path = "conflict_rebase.spec.rs"]
mod rebase_tests;
#[cfg(test)]
#[path = "conflict.spec.rs"]
mod tests;

/// 미병합 인덱스를 경로별 공통 조상·현재·수신 객체로 해석한다.
fn conflict_entries(index: &[u8]) -> Result<BTreeMap<&str, [Option<&str>; 3]>, String> {
    let index = std::str::from_utf8(index).map_err(|_| "resolve: conflict paths must be UTF-8")?;
    let mut files = BTreeMap::new();
    for row in index.split_terminator('\0') {
        let (entry, path) = row
            .split_once('\t')
            .ok_or("resolve: malformed unmerged index")?;
        let mut fields = entry.split(' ');
        let mode = fields.next().unwrap_or_default();
        let object = fields
            .next()
            .filter(|o| oid(o))
            .ok_or("resolve: malformed unmerged object ID")?;
        let stage = match fields.next() {
            Some("1") => 0,
            Some("2") => 1,
            Some("3") => 2,
            _ => return Err("resolve: malformed unmerged stage".into()),
        };
        if !matches!(mode, "100644" | "100755") || fields.next().is_some() {
            return Err("resolve: only regular text-file conflicts are supported".into());
        }
        if path.split('/').any(|p| {
            p.is_empty()
                || p == "."
                || p == ".."
                || p.eq_ignore_ascii_case(".git")
                || p.chars().any(char::is_control)
        }) {
            return Err("resolve: unsafe conflict path".into());
        }
        let stages = files.entry(path).or_insert([None; 3]);
        if stages[stage].replace(object).is_some() {
            return Err("resolve: duplicate unmerged stage".into());
        }
    }
    if files
        .values()
        .any(|entries| entries[1].is_none() || entries[2].is_none())
    {
        return Err("resolve: deletion conflicts require manual resolution".into());
    }
    Ok(files)
}

/// NUL이 없는 UTF-8 텍스트만 충돌 내용으로 허용한다.
fn text(bytes: &[u8]) -> Result<&str, String> {
    if bytes.contains(&0) {
        return Err("resolve: binary conflicts are not supported".into());
    }
    std::str::from_utf8(bytes).map_err(|_| "resolve: only UTF-8 text is supported".into())
}

/// 두 메타데이터가 같은 장치와 inode를 가리키는지 확인한다.
fn same_file(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// 부모 디렉터리와 단일 링크 일반 파일을 확인한 뒤 메타데이터와 내용을 읽는다.
fn read_regular(root: &Path, path: &str) -> Result<(Metadata, Vec<u8>), String> {
    let mut at = root.to_path_buf();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        at.push(part);
        if parts.peek().is_some() && !fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir()) {
            return Err("resolve: conflict parent is not a real directory".into());
        }
    }
    let unsafe_file = "resolve: expected a regular, single-link conflict file";
    let metadata = fs::symlink_metadata(&at).map_err(|_| unsafe_file)?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(unsafe_file.into());
    }
    let mut file = File::open(at).map_err(|_| unsafe_file)?;
    let opened = file.metadata().map_err(|_| unsafe_file)?;
    if !same_file(&metadata, &opened) || opened.nlink() != 1 {
        return Err(unsafe_file.into());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|_| "resolve: could not read conflict file")?;
    Ok((metadata, bytes))
}

/// 경로별 Git 속성을 검사해 바이너리 충돌을 거부하고 마커 너비를 구한다.
fn marker_sizes<'a>(
    root: &Path,
    paths: impl Iterator<Item = &'a str>,
) -> Result<Vec<usize>, String> {
    let mut args = vec![
        "check-attr",
        "-z",
        "diff",
        "merge",
        "text",
        "conflict-marker-size",
        "--",
    ];
    args.extend(paths);
    let output = git(root, "conflict attributes", &args)?;
    let output =
        std::str::from_utf8(&output).map_err(|_| "resolve: invalid conflict attributes")?;
    let mut fields = output.split_terminator('\0');
    let mut sizes = Vec::with_capacity(args.len() - 7);
    for &path in &args[7..] {
        for attribute in ["diff", "merge", "text", "conflict-marker-size"] {
            if fields.next() != Some(path) || fields.next() != Some(attribute) {
                return Err("resolve: unexpected conflict attributes".into());
            }
            let value = fields
                .next()
                .ok_or("resolve: incomplete conflict attributes")?;
            if attribute == "conflict-marker-size" {
                sizes.push(
                    value
                        .parse::<i32>()
                        .ok()
                        .filter(|&n| n > 0)
                        .map_or(7, |n| n as usize),
                );
            } else if value == "unset" || attribute == "merge" && value == "binary" {
                return Err("resolve: binary conflicts are not supported".into());
            }
        }
    }
    Ok(sizes)
}

/// 내용에 지정한 너비의 충돌 마커로 시작하는 줄이 있는지 확인한다.
fn has_markers(content: &str, size: usize) -> bool {
    content.lines().any(|line| {
        let bytes = line.as_bytes();
        bytes.first().is_some_and(|ch| {
            matches!(*ch, b'<' | b'=' | b'>' | b'|')
                && bytes
                    .get(..size)
                    .is_some_and(|prefix| prefix.iter().all(|byte| byte == ch))
                && bytes.get(size).is_none_or(|next| *next == b' ')
        })
    })
}

/// 현재 스테이징된 변경의 NUL 구분 원시 diff를 읽는다.
fn staged(root: &Path) -> Result<Vec<u8>, String> {
    git(
        root,
        "merge index",
        &[
            "diff",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "-z",
            "--",
        ],
    )
}

/// 명시된 에이전트 경로를 사용하거나 PATH에서 실행 가능한 파일을 찾는다.
fn agent_executable(repo: &Repo, kind: &str) -> Result<PathBuf, String> {
    if let Some(path) = &repo.agent_bin {
        return Ok(path.clone());
    }
    let path = std::env::var_os("PATH").ok_or("resolve: agent not found in PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(kind))
        .find(|file| fs::metadata(file).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0))
        .and_then(|path| std::path::absolute(path).ok())
        .ok_or_else(|| "resolve: agent not found in PATH".into())
}

/// 격리된 임시 작업 공간에서 에이전트로 충돌을 해결하고 검증된 내용만 스테이징한다.
///
/// # Errors
/// 충돌 입력, 파일 형식, 에이전트 실행, 결과 검사 또는 Git 작업 오류를 반환한다.
pub(crate) fn resolve_conflicts(
    repo: &Repo,
    root: &Path,
    index: &[u8],
    current: &str,
    incoming: &str,
) -> Result<(), String> {
    resolve_with_verify(repo, root, index, || {
        validate(repo)?;
        check_merge(root, current, incoming)
    })
}

/// 재배치 중인 파일을 수정하기 전후에 호출자가 기록된 Git 상태를 대조한다.
pub(crate) fn resolve_rebase_conflicts(
    repo: &Repo,
    root: &Path,
    index: &[u8],
    _current: &str,
    _incoming: &str,
    verify: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    verify()?;
    resolve_with_verify(repo, root, index, verify)
}

fn resolve_with_verify(
    repo: &Repo,
    root: &Path,
    index: &[u8],
    verify: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    let (kind, executable) = if let Some(kind) = repo.agent.as_deref() {
        (kind, agent_executable(repo, kind)?)
    } else if repo.agent_bin.is_none() {
        ["hermes", "omp"]
            .into_iter()
            .find_map(|kind| agent_executable(repo, kind).ok().map(|path| (kind, path)))
            .ok_or("resolve: no agent configured or available in PATH")?
    } else {
        return Err("resolve: no agent configured".into());
    };
    let entries = conflict_entries(index)?;
    let sizes = marker_sizes(root, entries.keys().copied())?;
    let workspace = tempfile::tempdir().map_err(|_| "resolve: could not create agent workspace")?;
    let temp = fs::canonicalize(workspace.path())
        .map_err(|_| "resolve: could not locate agent workspace")?;
    if temp.starts_with(root) {
        return Err("resolve: agent workspace must be outside the working tree".into());
    }
    let temp_metadata =
        fs::symlink_metadata(&temp).map_err(|_| "resolve: could not inspect agent workspace")?;
    let mut originals = Vec::with_capacity(entries.len());
    for (&path, stages) in &entries {
        for object in stages.iter().flatten() {
            text(&git(root, "conflict blob", &["cat-file", "blob", object])?)?;
        }
        let (metadata, bytes) = read_regular(root, path)?;
        text(&bytes)?;
        let copy = temp.join(path);
        fs::create_dir_all(copy.parent().ok_or("resolve: missing conflict parent")?)
            .and_then(|_| fs::write(copy, &bytes))
            .map_err(|_| "resolve: could not copy conflict file")?;
        originals.push((metadata, bytes));
    }
    let before = staged(root)?;
    agents::resolve(
        kind,
        &executable,
        &temp,
        AGENT_TIMEOUT,
        repo.webhook_env.as_deref(),
    )
    .map_err(|error| format!("resolve: {error}"))?;
    if !fs::symlink_metadata(&temp).is_ok_and(|m| m.is_dir() && same_file(&m, &temp_metadata)) {
        return Err("resolve: agent workspace was replaced".into());
    }
    let mut replacements = Vec::with_capacity(entries.len());
    for (path, size) in entries.keys().zip(sizes) {
        let (_, bytes) = read_regular(&temp, path)?;
        if has_markers(text(&bytes)?, size) {
            return Err("resolve: agent left conflict markers".into());
        }
        replacements.push(bytes);
    }
    verify()?;
    if unmerged(root)? != index || staged(root)? != before {
        return Err("resolve: Git index changed during agent run".into());
    }
    for (&path, (original, content)) in entries.keys().zip(&originals) {
        let (metadata, bytes) = read_regular(root, path)?;
        if !same_file(&metadata, original)
            || metadata.mode() != original.mode()
            || bytes != *content
        {
            return Err("resolve: original conflict file changed during agent run".into());
        }
    }
    // The workspace is data, not a sandbox. Import only validated file contents;
    // never use agent-supplied paths, metadata, Git actions or extra output files.
    for ((&path, (metadata, _)), bytes) in entries.keys().zip(originals).zip(replacements) {
        let path = root.join(path);
        let mut file = tempfile::NamedTempFile::new_in(
            path.parent().ok_or("resolve: missing original parent")?,
        )
        .map_err(|_| "resolve: could not prepare resolved file")?;
        file.write_all(&bytes)
            .and_then(|_| file.as_file().set_permissions(metadata.permissions()))
            .map_err(|_| "resolve: could not write resolved file")?;
        file.persist(path)
            .map_err(|_| "resolve: could not replace conflict file")?;
    }
    let mut args = vec!["add", "--"];
    args.extend(entries.keys().copied());
    git(root, "stage resolved files", &args)?;
    if !unmerged(root)?.is_empty() {
        return Err("resolve: unresolved paths remain".into());
    }
    Ok(())
}
