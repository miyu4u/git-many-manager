use super::command::bounded;
use serde::Serialize;
use std::path::Path;

const MAX_PUBLIC_PATHS: usize = 16;
const MAX_DIFF_OUTPUT: usize = 1024 * 1024;

#[derive(Default, Serialize)]
struct Stats {
    added: u64,
    modified: u64,
    removed: u64,
    renamed: u64,
    type_changed: u64,
    binary: u64,
    gitlinks: u64,
    inserted: u64,
    deleted_lines: u64,
    public_paths: Vec<String>,
    paths_truncated: bool,
}

/// 두 Git 후보 tree 사이의 집계와 명시적으로 공개된 경로를 JSON으로 반환한다.
/// # Errors
/// Git 조회 또는 집계 형식 검증이 실패하면 오류를 반환한다.
pub(crate) fn summarize_commit(
    root: &Path,
    parent: &str,
    tree: &str,
    kind: &str,
    public_paths: &[String],
) -> Result<String, &'static str> {
    let diff = |format| {
        bounded(
            root,
            &[
                "diff",
                format,
                "-z",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                "-l1000",
                "--ignore-submodules=none",
                parent,
                tree,
                "--",
            ],
            MAX_DIFF_OUTPUT,
        )
        .map_err(|reason| match reason {
            "cancelled" | "cleanup" => reason,
            "output_limit" => "summary_limit",
            _ => "summary",
        })
    };
    let stats = parse(&diff("--raw")?, &diff("--numstat")?, public_paths).map_err(|_| "summary")?;
    serde_json::to_string(&serde_json::json!({"kind": kind, "changes": stats}))
        .map_err(|_| "summary")
}

fn parse(names: &[u8], nums: &[u8], public_paths: &[String]) -> Result<Stats, ()> {
    let mut stats = Stats::default();
    let mut entries = records(names)?;
    while let Some(header) = entries.next() {
        let mut fields = header
            .strip_prefix(b":")
            .ok_or(())?
            .split(|byte| *byte == b' ');
        let old_mode = fields.next().ok_or(())?;
        let new_mode = fields.next().ok_or(())?;
        let status = fields.nth(2).ok_or(())?;
        if fields.next().is_some() {
            return Err(());
        }
        if old_mode == b"160000" || new_mode == b"160000" {
            stats.gitlinks += 1;
        }
        let counter = match status {
            b"A" => &mut stats.added,
            b"M" => &mut stats.modified,
            b"D" => &mut stats.removed,
            b"T" => &mut stats.type_changed,
            [b'R', ..] => &mut stats.renamed,
            _ => return Err(()),
        };
        *counter += 1;
        add_path(entries.next().ok_or(())?, public_paths, &mut stats);
        if status.starts_with(b"R") {
            add_path(entries.next().ok_or(())?, public_paths, &mut stats);
        }
    }
    let mut entries = records(nums)?;
    while let Some(record) = entries.next() {
        let mut fields = record.splitn(3, |byte| *byte == b'\t');
        let add = fields.next().ok_or(())?;
        let remove = fields.next().ok_or(())?;
        if fields.next().ok_or(())?.is_empty() {
            for _ in 0..2 {
                if entries.next().ok_or(())?.is_empty() {
                    return Err(());
                }
            }
        }
        match (add, remove) {
            (b"-", b"-") => stats.binary += 1,
            (a, b) => {
                stats.inserted = stats.inserted.checked_add(number(a)?).ok_or(())?;
                stats.deleted_lines = stats.deleted_lines.checked_add(number(b)?).ok_or(())?;
            }
        }
    }
    Ok(stats)
}

fn records(bytes: &[u8]) -> Result<impl Iterator<Item = &[u8]>, ()> {
    let count = bytes.iter().filter(|byte| **byte == 0).count();
    if !bytes.is_empty() && !bytes.ends_with(&[0]) {
        return Err(());
    }
    Ok(bytes.split(|byte| *byte == 0).take(count))
}

fn number(bytes: &[u8]) -> Result<u64, ()> {
    std::str::from_utf8(bytes)
        .map_err(|_| ())?
        .parse()
        .map_err(|_| ())
}

fn add_path(bytes: &[u8], public_paths: &[String], stats: &mut Stats) {
    let Ok(path) = std::str::from_utf8(bytes) else {
        return;
    };
    if safe_path(path)
        && public_paths.iter().any(|public| public == path)
        && !stats.public_paths.iter().any(|existing| existing == path)
    {
        if stats.public_paths.len() == MAX_PUBLIC_PATHS {
            stats.paths_truncated = true;
        } else {
            stats.public_paths.push(path.to_owned());
        }
    }
}

/// 제한된 공개 경로 형식과 민감 이름의 제외 규칙을 적용한다.
pub(crate) fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 160
        && path.split('/').all(|part| {
            let lower = part.to_ascii_lowercase();
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                && ![
                    "secret",
                    "credential",
                    "token",
                    "password",
                    "private",
                    "id_rsa",
                    "id_ed25519",
                ]
                .iter()
                .any(|word| lower.contains(word))
                && ![".pem", ".key", ".p12", ".pfx"]
                    .iter()
                    .any(|ext| lower.ends_with(ext))
        })
}

#[cfg(test)]
#[path = "commit_summary.spec.rs"]
mod tests;
