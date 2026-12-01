use super::{MAIN, parent};
use crate::{Repo, git, state::Store, submodules};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Parents {
    pub head: String,
    pub index: String,
    ancestry: Vec<(PathBuf, String)>,
}

impl Parents {
    /// 부모 커밋과 인덱스가 가리키는 자식 커밋 및 조상별 HEAD를 고정한다.
    pub(super) fn read(repo: &Repo, module: &Path) -> Result<Self, String> {
        let mut ancestor = parent(repo, module);
        let rel = module.strip_prefix(ancestor).map_err(|e| e.to_string())?;
        let root = repo.path.join(ancestor);
        let head = submodules::tree_links(&root, "HEAD")?
            .remove(rel)
            .ok_or("missing parent HEAD gitlink; inspect topology")?;
        let index = submodules::index_links(&root)?
            .remove(rel)
            .ok_or("missing parent index gitlink; inspect topology")?;
        let mut ancestry = Vec::new();
        loop {
            ancestry.push((ancestor.into(), git::head(&repo.path.join(ancestor))?));
            if ancestor.as_os_str().is_empty() {
                break;
            }
            ancestor = parent(repo, ancestor);
        }
        Ok(Self {
            head,
            index,
            ancestry,
        })
    }
}

/// 직접 참조만 허용한다. 끊어진 심볼릭 참조도 '부재'로 간주하지 않는다.
pub(super) fn direct_ref(root: &Path, name: &str) -> Result<Option<String>, String> {
    let (status, _) = git::run(
        root,
        "direct ref",
        &["symbolic-ref", "-q", "--no-recurse", name],
    )?;
    if status.code() != Some(1) {
        return Err(format!(
            "cannot use symbolic or unreadable ref {name}; inspect it manually"
        ));
    }
    let (status, out) = git::run(root, "local ref", &["rev-parse", "--verify", "-q", name])?;
    if status.code() == Some(1) && out.is_empty() {
        return Ok(None);
    }
    let oid = std::str::from_utf8(&out)
        .ok()
        .and_then(|s| s.strip_suffix('\n'))
        .filter(|s| status.success() && git::oid(s))
        .ok_or_else(|| format!("invalid ref {name}"))?;
    if git::line(root, "local commit", &["cat-file", "-t", oid])? != "commit" {
        return Err(format!("{name} does not point directly to a commit"));
    }
    Ok(Some(oid.to_owned()))
}

pub(super) const CONFIG: [(&str, &str); 2] = [
    ("branch.main.remote", "origin"),
    ("branch.main.merge", MAIN),
];

/// 현재 적용되는 설정이 없거나 정확히 하나의 승인된 값인지 확인한다.
pub(super) fn configured(root: &Path, key: &str, expected: &str) -> Result<bool, String> {
    let (status, value) = git::run(
        root,
        "main configuration",
        &["config", "-z", "--get-all", key],
    )?;
    if status.code() == Some(1) && value.is_empty() {
        Ok(false)
    } else if status.success() && value.strip_suffix(b"\0") == Some(expected.as_bytes()) {
        Ok(true)
    } else {
        Err(format!(
            "{key} differs from the expected unique value {expected}; review it manually"
        ))
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Local {
    pub head: String,
    pub main: Option<String>,
    pub config: [bool; 2],
}

impl Local {
    pub(super) fn read(root: &Path) -> Result<Self, String> {
        Ok(Self {
            head: git::head(root)?,
            main: direct_ref(root, MAIN)?,
            config: [
                configured(root, CONFIG[0].0, CONFIG[0].1)?,
                configured(root, CONFIG[1].0, CONFIG[1].1)?,
            ],
        })
    }

    pub(super) fn matches_transition(&self, start: &Self, result: &str, attached: bool) -> bool {
        if attached {
            self.config == [true, true]
                && self.main.as_ref() == Some(&self.head)
                && (self.head == result || start.main.as_ref() == Some(&self.head))
        } else {
            self.head == start.head
                && self.main == start.main
                && self
                    .config
                    .iter()
                    .zip(start.config)
                    .all(|(now, before)| !before || *now)
        }
    }
}

/// Git이 체크아웃할 때 실제로 확인할 브랜치와 다른 작업 트리의 점유를 사전 검사한다.
pub(super) fn available(root: &Path, attached: bool) -> Result<(), String> {
    let (status, branch) = git::run(
        root,
        "checkout identity",
        &["symbolic-ref", "--no-recurse", "-q", "HEAD"],
    )?;
    if !(attached && status.success() && branch.strip_suffix(b"\n") == Some(MAIN.as_bytes())
        || !attached && status.code() == Some(1))
    {
        return Err("checkout no longer matches reviewed branch; inspect and preview again".into());
    }
    let rows = git::git(
        root,
        "worktree ownership",
        &["worktree", "list", "--porcelain", "-z"],
    )?;
    // 흡수된 서브모듈에서 Git은 기본 worktree 경로 대신 .git/modules 경로를 보고한다.
    // 현재 HEAD를 위에서 직접 확인했으므로 경로 철자와 무관하게 추가 점유자를 센다.
    let owners = rows
        .split(|b| *b == 0)
        .filter(|row| *row == b"branch refs/heads/main")
        .count();
    if owners != usize::from(attached) {
        return Err("main is in another worktree; release it there and preview again".into());
    }
    Ok(())
}

/// 숨겨진 인덱스 플래그와 추적·미추적 파일 및 자식 작업을 포함한 진단을 반환한다.
pub(super) fn work(root: &Path) -> Result<String, String> {
    let flags = git::git(root, "checkout index flags", &["ls-files", "-v", "-z"])?;
    if let Some(entry) = flags.split(|b| *b == 0).find(|row| {
        row.first()
            .is_some_and(|b| *b == b'S' || b.is_ascii_lowercase())
    }) {
        return Ok(format!(
            "skip-worktree or assume-unchanged entry {:?}; inspect its content and clear the flag manually",
            String::from_utf8_lossy(entry)
        ));
    }
    let status = git::git(
        root,
        "checkout status",
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    Ok(String::from_utf8_lossy(&status)
        .trim_end_matches('\n')
        .to_owned())
}

fn advertised(root: &Path, url: &str) -> Result<String, String> {
    let (status, row) = git::run(
        root,
        "remote main",
        &["ls-remote", "--exit-code", "--refs", "--", url, MAIN],
    )?;
    if status.code() == Some(2) {
        return Err("remote main is absent; verify the intended remote branch manually".into());
    }
    let id = std::str::from_utf8(&row)
        .ok()
        .and_then(|row| row.strip_suffix("\trefs/heads/main\n"))
        .filter(|id| status.success() && git::oid(id))
        .ok_or("cannot verify remote main; inspect remote access and retry")?;
    Ok(id.into())
}

/// 양방향 원격의 main이 일치하는지 확인하고, 필요한 커밋 객체만 참조 갱신 없이 가져온다.
pub(super) fn remote_main(store: &Store, root: &Path) -> Result<String, String> {
    let fetch = git::endpoint(root, "origin", false)?;
    let push = git::endpoint(root, "origin", true)?;
    let _permit = if git::local_endpoint(root, &fetch)?.is_none() {
        Some(crate::fetch_limit::acquire(store, &fetch)?)
    } else {
        None
    };
    let oid = advertised(root, "origin")?;
    if push != fetch && advertised(root, &push)? != oid {
        return Err("fetch and push endpoints disagree about main; inspect both branches".into());
    }
    if !git::run(root, "remote commit object", &["cat-file", "-e", &oid])?
        .0
        .success()
    {
        git::git(
            root,
            "fetch remote main for review",
            &[
                "fetch",
                "--no-tags",
                "--no-prune",
                "--no-prune-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--refmap=",
                "--",
                "origin",
                MAIN,
            ],
        )?;
    }
    if git::line(root, "verified remote commit", &["cat-file", "-t", &oid])? != "commit" {
        return Err("remote main does not point directly to a commit".into());
    }
    Ok(oid)
}
