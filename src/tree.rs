mod scope;

pub(crate) use scope::Scope;

use crate::{
    Hold, Repo,
    config::{CONFLICT_RESOLVED, SUBMODULE_MANIFEST, SYNC_PENDING, SYNC_READY, SYNC_UNCHANGED},
    git,
    state::Store,
    submodules::{self, Module},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// 루트와 모든 서브모듈의 HEAD에서 선언 파일 식별자를 수집한다.
///
/// # Errors
/// Git 조회에 실패하거나 선언 파일이 일반 파일이 아니면 오류를 반환한다.
pub(crate) fn schemas(
    root: &Path,
    modules: &[Module],
) -> Result<BTreeMap<PathBuf, Vec<u8>>, String> {
    std::iter::once(Path::new(""))
        .chain(modules.iter().map(|m| m.path.as_path()))
        .map(|p| Ok((p.into(), schema(&root.join(p), "HEAD")?)))
        .collect()
}

/// 지정한 리비전의 선언 파일 모드와 객체 ID를 반환한다.
fn schema(root: &Path, revision: &str) -> Result<Vec<u8>, String> {
    let row = git::git(
        root,
        "submodule manifest",
        &["ls-tree", "-z", revision, "--", SUBMODULE_MANIFEST],
    )?;
    if row.is_empty() {
        return Ok(row);
    }
    let (entry, _) = row.split_at(
        row.iter()
            .position(|b| *b == b'\t')
            .ok_or("invalid submodule manifest tree record")?,
    );
    let parts = entry.split(|b| *b == b' ').collect::<Vec<_>>();
    if parts.len() != 3 || parts[1] != b"blob" || !matches!(parts[0], b"100644" | b"100755") {
        return Err("submodule manifest must be a regular file".into());
    }
    Ok([parts[0], parts[2]].join(&b' '))
}

/// 인덱스의 선언 파일 모드와 객체 ID를 반환하고 미해결 항목을 거부한다.
fn index_schema(root: &Path) -> Result<Vec<u8>, String> {
    let row = git::git(
        root,
        "submodule index manifest",
        &["ls-files", "--stage", "-z", "--", SUBMODULE_MANIFEST],
    )?;
    if row.is_empty() {
        return Ok(row);
    }
    let end = row
        .iter()
        .position(|b| *b == b'\t')
        .ok_or("invalid submodule manifest index record")?;
    let parts = row[..end].split(|b| *b == b' ').collect::<Vec<_>>();
    if parts.len() != 3 || parts[2] != b"0" || row.iter().filter(|b| **b == 0).count() != 1 {
        return Err("submodule manifest index is unresolved".into());
    }
    Ok([parts[0], parts[1]].join(&b' '))
}

/// 경로를 포함하는 가장 가까운 등록 서브모듈 경로를 찾는다.
fn parent_path<'a>(modules: &'a [Module], path: &Path) -> &'a Path {
    modules
        .iter()
        .filter(|m| m.path != path && path.starts_with(&m.path))
        .map(|m| m.path.as_path())
        .max_by_key(|p| p.components().count())
        .unwrap_or(Path::new(""))
}

/// 저장소 목록에서 경로의 가장 가까운 부모를 찾는다.
fn parent<'a>(repo: &'a Repo, path: &Path) -> &'a Path {
    parent_path(&repo.modules, path)
}

/// 각 자식의 실제 원격 주소가 부모의 커밋된 선언과 일치하는지 확인한다.
///
/// # Errors
/// 경로나 URL이 유효하지 않거나 주소 검증에 실패하면 오류를 반환한다.
pub(crate) fn verify_urls(
    root: &Path,
    target: &git::Target,
    modules: &[Module],
) -> Result<(), String> {
    for child in modules {
        let prefix = parent_path(modules, &child.path);
        let parent_remote = if prefix.as_os_str().is_empty() {
            target.remote.as_str()
        } else {
            modules
                .iter()
                .find(|m| m.path == prefix)
                .and_then(|m| m.target.as_ref())
                .map_or("origin", |t| t.remote.as_str())
        };
        let relative = child
            .path
            .strip_prefix(prefix)
            .map_err(|_| "invalid registered submodule path")?;
        let child_remote = child
            .target
            .as_ref()
            .map_or("origin", |t| t.remote.as_str());
        at(
            &child.path,
            crate::module_urls::verify(
                &root.join(prefix),
                parent_remote,
                relative,
                &root.join(&child.path),
                child_remote,
            ),
        )?;
    }
    Ok(())
}

/// 분리된 서브모듈에 진행 중인 작업이나 로컬 변경이 없는지 확인한다.
fn detached_clean(root: &Path) -> Result<(), String> {
    git::idle(root)?;
    let state = git::git(
        root,
        "detached submodule status",
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
    )?;
    if !state.is_empty() {
        return Err(
            "detached submodule has local changes; attach a branch or clean it manually".into(),
        );
    }
    Ok(())
}

/// 오류에 해당 서브모듈 경로를 덧붙인다.
fn at(path: &Path, result: Result<(), String>) -> Result<(), String> {
    result.map_err(|e| format!("submodule {}: {e}", path.display()))
}

/// 등록된 토폴로지, 원격 주소와 선언 파일이 현재 상태와 일치하는지 확인한다.
fn inventory(store: &Store, repo: &Repo) -> Result<(), String> {
    git::validate(repo)?;
    git::idle(&repo.path)?;
    if submodules::discover(&repo.path)? != repo.modules {
        return Err("submodule topology, checked-out branch or remote changed; review and re-register the root".into());
    }
    verify_urls(&repo.path, &repo.target, &repo.modules)?;
    for prefix in
        std::iter::once(Path::new("")).chain(repo.modules.iter().map(|m| m.path.as_path()))
    {
        let scope = Scope {
            store,
            repo,
            prefix,
        };
        let root = scope.root();
        git::idle(&root)?;
        scope.check_schema(&schema(&root, "HEAD")?)?;
        scope.check_schema(&index_schema(&root)?)?;
        if !git::git(
            &root,
            "submodule manifest worktree",
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--",
                SUBMODULE_MANIFEST,
            ],
        )?
        .is_empty()
        {
            return Err("submodule manifest has local changes; review it manually".into());
        }
    }
    Ok(())
}

/// 동기화를 재개하기 전에 등록된 저장소 트리를 검증한다.
///
/// # Errors
/// 저장소 상태나 등록 정보가 일치하지 않으면 오류를 반환한다.
pub(crate) fn resumable(store: &Store, repo: &Repo) -> Result<(), String> {
    inventory(store, repo)
}

/// 분리된 자식이 깨끗하고 부모의 HEAD 및 인덱스와 정렬되어 있는지 확인한다.
fn detached_preflight(repo: &Repo) -> Result<(), String> {
    for m in &repo.modules {
        if m.target.is_some() {
            continue;
        }
        let root = repo.path.join(&m.path);
        at(&m.path, detached_clean(&root))?;
        let prefix = parent(repo, &m.path);
        let local = m
            .path
            .strip_prefix(prefix)
            .map_err(|_| "invalid registered submodule path")?;
        let parent_root = repo.path.join(prefix);
        let expected = submodules::tree_links(&parent_root, "HEAD")?;
        let staged = submodules::index_links(&parent_root)?;
        let actual = git::head(&root)?;
        if expected.get(local) != Some(&actual) || staged.get(local) != Some(&actual) {
            return at(&m.path, Err("detached HEAD does not match its parent's recorded commit; review before resuming".into()));
        }
    }
    Ok(())
}

/// 등록된 브랜치가 있는 자식을 동기화할 저장소 값으로 구성한다.
fn node(repo: &Repo, prefix: &Path, module: &Module) -> Result<Repo, String> {
    let mut child = repo.clone();
    child.path = repo.path.join(prefix);
    child.target = module
        .target
        .clone()
        .ok_or("detached submodule has no writable upstream")?;
    Ok(child)
}

/// 자식부터 루트 순서로 동기화하고 보류 상태를 호출자에게 전달한다.
///
/// # Errors
/// 사전 검증, 동기화 또는 보류 상태 저장에 실패하면 오류를 반환한다.
pub(crate) fn sync(
    store: &Store,
    repo: &Repo,
    note: &crate::sync_commit::CommitNote,
    mut hold: impl FnMut(Option<Hold>) -> Result<(), String>,
) -> Result<&'static str, String> {
    inventory(store, repo)?;
    detached_preflight(repo)?;
    let mut resolved = false;
    for module in &repo.modules {
        if module.target.is_none()
            || repo
                .modules
                .iter()
                .any(|parent| parent.target.is_none() && module.path.starts_with(&parent.path))
        {
            continue;
        }
        let child = node(repo, &module.path, module)?;
        let scope = Scope {
            store,
            repo,
            prefix: &module.path,
        };
        let outcome = git::sync_node(store, &child, &scope, note, |state| {
            hold(state.map(|state| match state {
                Hold::Pending { commit, .. } => Hold::Pending {
                    commit,
                    module: Some(module.path.clone()),
                },
                other => other,
            }))
        })
        .map_err(|err| format!("submodule {}: {err}", module.path.display()))?;
        if outcome == SYNC_PENDING {
            return Ok(outcome);
        }
        resolved |= outcome == CONFLICT_RESOLVED;
    }
    let scope = Scope {
        store,
        repo,
        prefix: Path::new(""),
    };
    let outcome = git::sync_node(store, repo, &scope, note, hold)?;
    Ok(
        if resolved && matches!(outcome, SYNC_READY | SYNC_UNCHANGED) {
            CONFLICT_RESOLVED
        } else {
            outcome
        },
    )
}

/// 지정한 루트 또는 자식의 보류 커밋을 검증하고 원격에 푸시한다.
///
/// # Errors
/// 등록 상태, HEAD 또는 발행 검증이 실패하거나 fetch·push가 실패하면 오류를 반환한다.
pub(crate) fn approve(
    store: &Store,
    repo: &Repo,
    commit: &str,
    module: Option<&Path>,
) -> Result<(), String> {
    inventory(store, repo)?;
    let prefix = module.unwrap_or(Path::new(""));
    let scope = Scope {
        store,
        repo,
        prefix,
    };
    let child;
    let target = if let Some(path) = module {
        child = node(
            repo,
            prefix,
            repo.modules
                .iter()
                .find(|m| m.path == path)
                .ok_or("pending submodule is not registered")?,
        )?;
        &child
    } else {
        repo
    };
    if git::head(&target.path)? != commit {
        return Err("approval: HEAD is not the pending commit".into());
    }
    let upstream = git::fetch_target(store, &target.path, &target.target)?;
    scope.verify_outgoing(commit, &upstream)?;
    git::push(target, commit)
}
