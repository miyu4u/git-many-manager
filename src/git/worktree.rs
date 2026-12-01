use std::{
    fs, io,
    path::{Path, PathBuf},
};

use super::{
    command::{boolean, git, line, terminated},
    remote::pin_endpoints,
};
use crate::Repo;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Target {
    root: PathBuf,
    pub(crate) branch: String,
    pub(crate) remote: String,
    pub(crate) upstream: String,
    pub(crate) endpoints: String,
}

/// 브랜치의 업스트림 설정 필드에서 단일 값을 읽는다.
fn upstream_config(root: &Path, branch: &str, field: &str) -> Result<String, String> {
    let key = format!("branch.{branch}.{field}");
    terminated(
        git(
            root,
            "upstream",
            &["config", "--null", "--get-all", "--", &key],
        )?,
        b'\0',
        "upstream",
    )
}

/// 작업 트리 루트와 현재 브랜치, 업스트림 및 원격 지문을 확인한다.
///
/// # Errors
/// 경로가 작업 트리 루트가 아니거나 브랜치, 업스트림 또는 원격을 확인할 수 없으면 오류를 반환한다.
pub fn inspect(path: &Path) -> Result<Target, String> {
    let path =
        fs::canonicalize(path).map_err(|_| "worktree: could not resolve repository directory")?;
    let root = line(&path, "worktree", &["rev-parse", "--show-toplevel"])?;
    let root = fs::canonicalize(root).map_err(|_| "worktree: could not resolve Git root")?;
    if root != path {
        return Err("worktree: register the working tree root".into());
    }
    let branch = line(&root, "branch", &["symbolic-ref", "--quiet", "HEAD"])?;
    head(&root)?;
    let short = branch
        .strip_prefix("refs/heads/")
        .ok_or("branch: HEAD is not a local branch")?;
    let remote = upstream_config(&root, short, "remote")?;
    let upstream = upstream_config(&root, short, "merge")?;
    if remote == "." || remote.chars().any(char::is_control) || !upstream.starts_with("refs/heads/")
    {
        return Err("upstream: expected a named remote and full branch ref".into());
    }
    git(&root, "upstream", &["check-ref-format", &upstream])?;
    let endpoints = pin_endpoints(&root, &remote)?;
    Ok(Target {
        root,
        branch,
        remote,
        upstream,
        endpoints,
    })
}

/// 현재 작업 트리 대상이 등록 당시와 같으면 루트 경로를 반환한다.
///
/// # Errors
/// 대상 조회에 실패하거나 등록된 대상과 다르면 오류를 반환한다.
pub(crate) fn validate(repo: &Repo) -> Result<&Path, String> {
    if inspect(&repo.path)? != repo.target {
        return Err("target: working tree, branch, upstream or remote endpoint changed".into());
    }
    Ok(&repo.target.root)
}

/// 진행 중인 Git 작업과 미병합 인덱스가 없는지 확인한다.
///
/// # Errors
/// Git 상태를 확인할 수 없거나 진행 중인 작업 또는 미병합 항목이 있으면 오류를 반환한다.
pub(crate) fn idle(root: &Path) -> Result<(), String> {
    let git_dir = line(
        root,
        "operation check",
        &["rev-parse", "--absolute-git-dir"],
    )?;
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_START",
        "BISECT_LOG",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ] {
        match fs::symlink_metadata(Path::new(&git_dir).join(name)) {
            Ok(_) => {
                return Err(
                    "operation check: existing Git operation; finish or abort it manually".into(),
                );
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(_) => return Err("operation check: could not inspect Git state".into()),
        }
    }
    if !unmerged(root)?.is_empty() {
        return Err("operation check: existing unmerged index; resolve it manually".into());
    }
    Ok(())
}

/// 문자열이 소문자 16진수로 된 전체 SHA-1 또는 SHA-256 객체 ID인지 확인한다.
pub(crate) fn oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

/// Git 참조를 전체 커밋 ID로 해석한다.
///
/// # Errors
/// 참조 해석에 실패하거나 결과가 전체 객체 ID가 아니면 오류를 반환한다.
pub(super) fn commit_at(root: &Path, phase: &str, reference: &str) -> Result<String, String> {
    let commit = line(root, phase, &["rev-parse", "--verify", reference])?;
    if !oid(&commit) {
        return Err(format!("{phase}: expected a full commit ID"));
    }
    Ok(commit)
}

/// 현재 HEAD의 전체 커밋 ID를 반환한다.
///
/// # Errors
/// HEAD를 커밋으로 해석할 수 없으면 오류를 반환한다.
pub(crate) fn head(root: &Path) -> Result<String, String> {
    commit_at(root, "HEAD", "HEAD^{commit}")
}

/// `before`가 `after`의 조상인지 Git으로 확인한다.
///
/// # Errors
/// Git 실행이 실패하거나 판별 가능한 종료 상태가 아니면 오류를 반환한다.
pub(crate) fn ancestor(root: &Path, before: &str, after: &str) -> Result<bool, String> {
    boolean(
        root,
        "ancestry",
        &["merge-base", "--is-ancestor", before, after],
    )
}

/// HEAD와 MERGE_HEAD가 예상한 현재 및 수신 커밋인지 확인한다.
///
/// # Errors
/// 부모 커밋을 읽을 수 없거나 예상한 값과 다르면 오류를 반환한다.
pub(super) fn check_merge(root: &Path, current: &str, incoming: &str) -> Result<(), String> {
    if head(root)? != current || commit_at(root, "merge state", "MERGE_HEAD^{commit}")? != incoming
    {
        return Err("merge state: unexpected parents".into());
    }
    Ok(())
}

/// 미병합 인덱스 항목을 NUL 구분 Git 출력으로 반환한다.
///
/// # Errors
/// Git 인덱스 조회에 실패하면 오류를 반환한다.
pub(super) fn unmerged(root: &Path) -> Result<Vec<u8>, String> {
    git(
        root,
        "unmerged index",
        &["ls-files", "--unmerged", "-z", "--"],
    )
}
