use super::{Scope, inventory, node};
use crate::{
    Hold, Repo, git,
    recovery::{CommitEvidence, Stage},
    state::{Entry, Store},
};
use std::path::Path;

fn target(repo: &Repo, module: Option<&Path>) -> Result<Repo, String> {
    match module {
        None => Ok(repo.clone()),
        Some(path) => node(
            repo,
            path,
            repo.modules
                .iter()
                .find(|m| m.path == path)
                .ok_or("recovery: submodule is not registered")?,
        ),
    }
}

/// 저장된 증거를 Git 상태와 대조해 완료 또는 중단된 통합의 보류 상태를 복구한다.
///
/// # Errors
/// 등록 대상, 작업 트리 또는 커밋이 저장된 증거와 일치하지 않으면 오류를 반환한다.
pub(crate) fn resume(store: &Store, repo: &Repo, entry: &mut Entry) -> Result<(), String> {
    let operation = match &entry.hold {
        Some(Hold::Detach { module, .. }) => {
            return Err(format!(
                "continue with recover-detached ROOT {}",
                module.display()
            ));
        }
        Some(Hold::Active { operation }) => operation.clone(),
        Some(Hold::Integrating | Hold::Blocked) => {
            return Err(
                "recovery state lacks integration evidence; preserve it and inspect manually"
                    .into(),
            );
        }
        Some(Hold::Pending { .. } | Hold::Approved { .. }) => {
            return Err("use approve for a pending commit".into());
        }
        None => return Err("repository is not blocked".into()),
    };
    if ![
        &operation.initial_head,
        &operation.current,
        &operation.incoming,
    ]
    .iter()
    .all(|oid| git::oid(oid))
        || operation.auto_push != repo.auto_push
    {
        return Err("recovery: invalid operation evidence".into());
    }
    let module = operation.module.as_deref();
    let target = target(repo, module)?;
    if target.target != operation.target {
        return Err("recovery: target changed".into());
    }
    super::resumable(store, repo)?;
    git::validate(&target)?;
    for oid in [
        &operation.initial_head,
        &operation.current,
        &operation.incoming,
    ] {
        git::git(
            &target.path,
            "recovery commit",
            &["cat-file", "-e", &format!("{oid}^{{commit}}")],
        )?;
    }
    if !git::ancestor(&target.path, &operation.initial_head, &operation.current)? {
        return Err("recovery: snapshot does not descend from initial HEAD".into());
    }
    if matches!(operation.stage, Stage::FastForward)
        && !git::ancestor(&target.path, &operation.current, &operation.incoming)?
    {
        return Err("recovery: incoming is not a fast-forward of current".into());
    }
    if matches!(operation.stage, Stage::CleanMerge(_))
        && (git::ancestor(&target.path, &operation.current, &operation.incoming)?
            || git::ancestor(&target.path, &operation.incoming, &operation.current)?)
    {
        return Err("recovery: recorded clean merge parents did not diverge".into());
    }
    let head = git::head(&target.path)?;
    if matches!(
        operation.stage,
        Stage::Reconcile | Stage::ReconcileMessage(_)
    ) {
        if operation.initial_head != operation.current
            || git::ancestor(&target.path, &operation.current, &operation.incoming)?
            || git::ancestor(&target.path, &operation.incoming, &operation.current)?
        {
            return Err(
                "recovery: invalid reconcile parents; preserve the hold and inspect manually"
                    .into(),
            );
        }
        if head != operation.current {
            let parents = git::line(
                &target.path,
                "reconcile parents",
                &["rev-list", "--parents", "-n", "1", &head],
            )?;
            if parents != format!("{head} {} {}", operation.current, operation.incoming) {
                return Err("recovery: HEAD does not match recorded reconcile parents; preserve the hold and inspect manually".into());
            }
        }
        if head != operation.current
            && let Stage::ReconcileMessage(evidence) = &operation.stage
        {
            verify_commit(&target.path, &head, evidence)?;
        }
        let scope = Scope {
            store,
            repo,
            prefix: module.unwrap_or(Path::new("")),
        };
        scope.verify_outgoing(&head, &operation.incoming)?;
        git::validate(&target)?;
        git::idle(&target.path)?;
        super::reconcile::clean(&target.path)?;
        if git::head(&target.path)? != head {
            return Err("recovery: HEAD changed while verifying reconciliation".into());
        }
        entry.hold = Some(Hold::Pending {
            commit: head,
            module: operation.module,
            target: Some(operation.target),
        });
        entry.last = None;
        return store.save_entry(repo.id, entry);
    }
    let proven_snapshot = if matches!(operation.stage, Stage::Snapshot) && head != operation.current
    {
        let evidence = operation
            .snapshot
            .as_ref()
            .ok_or("recovery: snapshot evidence missing; inspect manually")?;
        let parents = git::line(
            &target.path,
            "snapshot parents",
            &["rev-list", "--parents", "-n", "1", &head],
        )?;
        if parents != format!("{head} {}", operation.current) {
            return Err("recovery: snapshot commit differs from recorded evidence".into());
        }
        verify_commit(&target.path, &head, evidence)?;
        true
    } else {
        false
    };
    let next = if head == operation.current
        || matches!(operation.stage, Stage::FastForward)
        || proven_snapshot
    {
        if !proven_snapshot && head != operation.current && head != operation.incoming {
            return Err("recovery: unexpected HEAD".into());
        }
        verify_clean_worktree(&target.path)?;
        if head != operation.current && !proven_snapshot {
            let scope = Scope {
                store,
                repo,
                prefix: module.unwrap_or(Path::new("")),
            };
            if !scope.plan_commit(&head)?.is_empty() {
                return Err("recovery: incomplete submodule checkout; inspect manually".into());
            }
        }
        None
    } else {
        let parents = git::line(
            &target.path,
            "recovery parents",
            &["rev-list", "--parents", "-n", "1", &head],
        )?;
        let expected = format!("{head} {} {}", operation.current, operation.incoming);
        if parents != expected {
            return Err("recovery: HEAD does not match recorded merge parents".into());
        }
        let scope = Scope {
            store,
            repo,
            prefix: module.unwrap_or(Path::new("")),
        };
        let clean_merge = if let Stage::CleanMerge(evidence) = &operation.stage {
            verify_commit(&target.path, &head, evidence)?;
            true
        } else {
            false
        };
        if let Stage::ConflictMessage(evidence) = &operation.stage {
            verify_commit(&target.path, &head, evidence)?;
        }
        scope.verify_outgoing(&head, &operation.incoming)?;
        if clean_merge {
            git::validate(&target)?;
            git::idle(&target.path)?;
            verify_clean_worktree(&target.path)?;
            if git::head(&target.path)? != head {
                return Err("recovery: HEAD changed while verifying clean merge".into());
            }
            None
        } else {
            Some(Hold::Pending {
                commit: head,
                module: operation.module,
                target: Some(operation.target),
            })
        }
    };
    entry.hold = next;
    entry.last = None;
    store.save_entry(repo.id, entry)
}

pub(crate) fn verify_commit(
    root: &Path,
    head: &str,
    evidence: &CommitEvidence,
) -> Result<(), String> {
    if !git::oid(&evidence.tree) {
        return Err("recovery: invalid recorded tree".into());
    }
    let tree = git::line(
        root,
        "recovery tree",
        &["rev-parse", &format!("{head}^{{tree}}")],
    )?;
    let message = git::line(
        root,
        "recovery message",
        &["show", "-s", "--format=%B", head],
    )?;
    if tree != evidence.tree || message.trim_end_matches('\n') != evidence.message {
        return Err("recovery: commit differs from recorded evidence".into());
    }
    Ok(())
}

fn verify_clean_worktree(root: &Path) -> Result<(), String> {
    let changes = git::git(
        root,
        "recovery worktree",
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
    )?;
    if !changes.is_empty() {
        return Err("recovery: worktree changed after interruption; inspect manually".into());
    }
    Ok(())
}

// Inspect the actual push endpoint, not just the possibly different fetch endpoint.
fn published(store: &Store, repo: &Repo, commit: &str, scope: &Scope<'_>) -> Result<bool, String> {
    let upstream = git::fetch_target(store, &repo.path, &repo.target)?;
    let url = git::endpoint(&repo.path, &repo.target.remote, true)?;
    let row = git::line(
        &repo.path,
        "approval remote ref",
        &[
            "ls-remote",
            "--exit-code",
            "--refs",
            "--",
            &url,
            &repo.target.upstream,
        ],
    )?;
    let (remote_oid, remote_ref) = row.split_once('\t').ok_or("approval: invalid remote ref")?;
    if !git::oid(remote_oid) || remote_ref != repo.target.upstream || upstream != remote_oid {
        return Err("approval: fetch and push refs differ or changed; inspect manually".into());
    }
    if git::ancestor(&repo.path, commit, &upstream)? {
        return Ok(true);
    }
    if !git::ancestor(&repo.path, &upstream, commit)? {
        return Err("approval: remote diverged; reconcile manually".into());
    }
    scope.verify_outgoing(commit, &upstream)?;
    Ok(false)
}

/// 정확한 승인 기록을 저장한 다음 원격을 대조하고 필요한 경우에만 푸시한다.
pub(crate) fn approve(store: &Store, repo: &Repo, entry: &mut Entry) -> Result<(), String> {
    let (commit, module, saved_target, approved) = match &entry.hold {
        Some(Hold::Pending {
            commit,
            module,
            target,
        }) => (commit.clone(), module.clone(), target.clone(), false),
        Some(Hold::Approved {
            commit,
            module,
            target,
        }) => (commit.clone(), module.clone(), Some(target.clone()), true),
        _ => return Err("no commit is pending approval".into()),
    };
    if !git::oid(&commit) {
        return Err("approval: invalid commit ID".into());
    }
    let child = target(repo, module.as_deref())?;
    let saved_target = saved_target.ok_or(
        "approval: legacy pending state lacks target evidence; preserve it and inspect manually",
    )?;
    if saved_target != child.target {
        return Err("approval: recorded target changed".into());
    }
    inventory(store, repo)?;
    git::validate(&child)?;
    if git::head(&child.path)? != commit {
        return Err("approval: HEAD is not the pending commit".into());
    }
    let scope = Scope {
        store,
        repo,
        prefix: module.as_deref().unwrap_or(Path::new("")),
    };
    let already = published(store, &child, &commit, &scope)?;
    if !approved {
        entry.hold = Some(Hold::Approved {
            commit: commit.clone(),
            module,
            target: child.target.clone(),
        });
        store.save_entry(repo.id, entry)?;
    }
    if !already {
        git::push(&child, &commit)?;
    }
    entry.hold = None;
    entry.last = Some("approved".into());
    store.save_entry(repo.id, entry)
}
