use crate::{
    Repo, agents, git, logger::Logger, recovery::CommitEvidence, state::Store, tree::Scope,
};
use std::path::Path;

pub(crate) struct Prepared {
    pub(crate) text: String,
    pub(crate) tree: String,
}

impl Prepared {
    /// 저장소 대상, 커밋 부모와 인덱스가 준비한 후보와 같은지 검사한다.
    /// # Errors
    /// Git 상태가 바뀌거나 등록 범위를 벗어나면 오류를 반환한다.
    pub(crate) fn recheck(
        &self,
        repo: &Repo,
        scope: &Scope<'_>,
        parents: &[&str],
    ) -> Result<(), String> {
        let root = git::validate(repo)?;
        match parents {
            [parent] => {
                git::idle(root)?;
                if git::head(root)? != *parent {
                    return Err("commit candidate: HEAD changed".into());
                }
                scope.check_snapshot()?;
            }
            [first, second] => {
                git::check_merge(root, first, second)?;
                if !scope.plan_merge()?.is_empty() {
                    return Err("commit candidate: gitlink alignment changed".into());
                }
            }
            _ => return Err("commit candidate: invalid parent count".into()),
        }
        if index_tree(root)? != self.tree {
            return Err("commit candidate: index changed".into());
        }
        if crate::runtime::shutdown_requested() {
            return Err("commit message: daemon shutdown requested".into());
        }
        Ok(())
    }

    /// 실제 커밋의 tree와 부모 및 메시지를 저장된 후보와 대조한다.
    /// # Errors
    /// Git 훅이나 동시 변경이 증거와 다른 결과를 만들면 자동 게시를 중단한다.
    pub(crate) fn verify(
        root: &Path,
        oid: &str,
        parents: &[&str],
        evidence: &CommitEvidence,
    ) -> Result<(), String> {
        let actual = git::line(
            root,
            "commit evidence parents",
            &["rev-list", "--parents", "-n", "1", oid],
        )?;
        if actual != format!("{oid} {}", parents.join(" ")) {
            return Err("commit differs from recorded parents; automatic publication held".into());
        }
        crate::tree::verify_commit(root, oid, evidence)
            .map_err(|_| "commit differs from recorded evidence; automatic publication held".into())
    }
}

/// 현재 인덱스의 제한 요약으로 메시지를 준비한다. 일반 생성 실패는 기본 제목을 사용한다.
/// # Errors
/// 대기 중 Git 상태가 변하거나 종료 요청 또는 프로세스 정리 실패를 관측하면 커밋을 중단한다.
pub(crate) fn prepare(
    store: &Store,
    repo: &Repo,
    scope: &Scope<'_>,
    kind: &str,
    parents: &[&str],
    fallback: &str,
) -> Result<Option<Prepared>, String> {
    let Some(config) = store.commit_message() else {
        return Ok(None);
    };
    let mut candidate = Prepared {
        text: fallback.to_owned(),
        tree: index_tree(&repo.path)?,
    };
    candidate.recheck(repo, scope, parents)?;
    let paths: Vec<String> = config
        .public_paths
        .get(&repo.id)
        .into_iter()
        .flatten()
        .filter_map(|path| Path::new(path).strip_prefix(scope.module_prefix()).ok())
        .filter_map(|path| path.to_str().map(str::to_owned))
        .collect();
    let generated =
        match git::summarize_commit(&repo.path, parents[0], &candidate.tree, kind, &paths) {
            Ok(summary) => {
                agents::generate_commit_message(config, scope.registration_root(), &summary)
            }
            Err(reason) => Err(reason),
        };
    match generated {
        Ok(text) => candidate.text = text,
        Err("cancelled") => return Err("commit message: daemon shutdown requested".into()),
        Err("cleanup") => return Err("commit message: process cleanup failed".into()),
        Err(reason) => store.logger().info(format_args!(
            "commit-message repo={} stage={kind} fallback={reason}",
            repo.id
        )),
    }
    candidate.recheck(repo, scope, parents)?;
    Ok(Some(candidate))
}

fn index_tree(root: &Path) -> Result<String, String> {
    git::line(root, "commit evidence tree", &["write-tree"])
}

/// 생성 기능을 사용하는 커밋은 준비한 메시지의 바이트를 유지하며 기존 훅을 실행한다.
/// # Errors
/// Git 또는 커밋 훅이 실패하면 오류를 반환한다.
pub(crate) fn commit(root: &Path, phase: &str, text: &str, prepared: bool) -> Result<(), String> {
    let args = if prepared {
        vec!["commit", "--cleanup=verbatim", "-m", text]
    } else {
        vec!["commit", "-m", text]
    };
    git::git(root, phase, &args).map(|_| ())
}
