use super::{Scope, inventory, node};
use crate::{
    Hold, Repo,
    commit_message::{self, Prepared},
    git,
    recovery::{CommitEvidence, Operation, Stage},
    state::{Entry, Store},
};
use std::path::Path;

/// 등록 루트 잠금 아래 정확한 보류 커밋을 재통합하고 결과를 다시 승인 대기시킨다.
///
/// # Errors
/// 대상·HEAD·작업 트리 검증, 원격 조회, 병합 또는 내구성 있는 상태 기록이 실패하면
/// 기존 커밋과 복구 증거를 보존한 채 오류를 반환한다. 이 함수는 푸시하지 않는다.
pub(crate) fn reconcile(store: &Store, repo: &Repo, entry: &mut Entry) -> Result<(), String> {
    let (commit, module, saved) = match &entry.hold {
        Some(Hold::Pending {
            commit,
            module,
            target,
        }) => (commit.clone(), module.clone(), target.clone()),
        Some(Hold::Approved {
            commit,
            module,
            target,
        }) => (commit.clone(), module.clone(), Some(target.clone())),
        _ => return Err("no commit is pending reconciliation; inspect status --json".into()),
    };
    let prefix = module.as_deref().unwrap_or(Path::new(""));
    let child = if let Some(path) = &module {
        node(
            repo,
            path,
            repo.modules
                .iter()
                .find(|m| m.path == *path)
                .ok_or("reconcile: pending submodule is not registered")?,
        )?
    } else {
        repo.clone()
    };
    let context = format!("reconcile {} (pending {commit})", child.path.display());
    let result = (|| {
        if !git::oid(&commit) || saved.as_ref() != Some(&child.target) {
            return Err("recorded target or commit is invalid; preserve the state and verify the original registration manually".into());
        }
        inventory(store, repo)?;
        preflight(&child, &commit)?;
        let scope = Scope {
            store,
            repo,
            prefix,
        };
        let incoming = git::fetch_target(store, &child.path, &child.target)?;
        scope.check_incoming(&incoming)?;
        if git::ancestor(&child.path, &commit, &incoming)? {
            // A fetch endpoint alone cannot prove publication at a different push URL.
            let url = git::endpoint(&child.path, &child.target.remote, true)?;
            let row = git::line(
                &child.path,
                "reconcile push ref",
                &[
                    "ls-remote",
                    "--exit-code",
                    "--refs",
                    "--",
                    &url,
                    &child.target.upstream,
                ],
            )?;
            let (published, reference) = row.split_once('\t').ok_or("invalid push endpoint ref")?;
            if reference != child.target.upstream
                || !git::oid(published)
                || !git::ancestor(&child.path, &commit, published).unwrap_or(false)
            {
                return Err("push endpoint does not contain the pending commit; hold retained; inspect both remote branches".into());
            }
            preflight(&child, &commit)?;
            entry.hold = None;
            entry.last = Some("reconciled".into());
            return store.save_entry(repo.id, entry);
        }
        scope.verify_outgoing(&commit, &incoming)?;
        if git::ancestor(&child.path, &incoming, &commit)? {
            return Err(
                "remote is behind the exact pending commit; use approve ROOT (hold retained)"
                    .into(),
            );
        }
        preflight(&child, &commit)?;
        entry.hold = Some(Hold::Active {
            operation: Operation {
                target: child.target.clone(),
                module: module.clone(),
                initial_head: commit.clone(),
                current: commit.clone(),
                incoming: incoming.clone(),
                auto_push: repo.auto_push,
                stage: Stage::Reconcile,
                blocked: false,
                snapshot: None,
            },
        });
        store.save_entry(repo.id, entry)?;
        // No Git mutation may precede the durable P/U record above.
        preflight(&child, &commit)?;
        let (status, _) = git::run(
            &child.path,
            "reconcile merge",
            &[
                "merge",
                "--no-ff",
                "--no-squash",
                "--no-commit",
                "--no-edit",
                "--no-autostash",
                "--no-overwrite-ignore",
                &incoming,
            ],
        )?;
        if !status.success() {
            return Err("merge did not complete; preserve the hold, resolve and commit in this target then run resume ROOT, or run git merge --abort there and resume ROOT to restore the original pending commit".into());
        }
        scope.apply(scope.plan_merge()?)?;
        let parents = [commit.as_str(), incoming.as_str()];
        let fallback = "Reconcile pending commit with upstream";
        let draft =
            commit_message::prepare(store, &child, &scope, "reconcile", &parents, fallback)?;
        if let Some(candidate) = draft {
            let evidence = CommitEvidence {
                tree: candidate.tree.clone(),
                message: candidate.text.clone(),
            };
            if let Some(Hold::Active { operation }) = &mut entry.hold {
                operation.stage = Stage::ReconcileMessage(evidence.clone());
            }
            store.save_entry(repo.id, entry)?;
            candidate.recheck(&child, &scope, &parents)?;
            commit_message::commit(&child.path, "reconcile commit", &evidence.message, true)?;
            Prepared::verify(&child.path, &git::head(&child.path)?, &parents, &evidence)?;
        } else {
            commit_message::commit(&child.path, "reconcile commit", fallback, false)?;
        }
        // The dedicated recovery stage always produces Pending, even with auto-push enabled.
        super::recovery::resume(store, repo, entry)
    })();
    result.map_err(|error: String| format!("{context}: {error}"))
}

fn preflight(repo: &Repo, expected: &str) -> Result<(), String> {
    git::validate(repo)?;
    git::idle(&repo.path)?;
    let actual = git::head(&repo.path)?;
    if actual != expected {
        return Err(format!(
            "HEAD mismatch: expected {expected}, actual {actual}; restore the exact pending HEAD manually without discarding local work, then retry reconcile ROOT"
        ));
    }
    clean(&repo.path)
}

/// 대상 경로의 인덱스·작업 트리·자식에 미승인 변경이 없는지 확인한다.
///
/// # Errors
/// Git 조회에 실패하거나 추적·미추적 파일 및 자식에 변경이 있으면 오류를 반환한다.
pub(super) fn clean(root: &Path) -> Result<(), String> {
    if !git::git(
        root,
        "reconcile worktree",
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?
    .is_empty()
    {
        return Err("uncommitted changes; preserve and move local work aside manually, then retry reconcile ROOT".into());
    }
    Ok(())
}
