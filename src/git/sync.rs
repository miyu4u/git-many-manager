use super::{
    command::{boolean, failed, git, line, run},
    conflict::resolve_conflicts,
    remote::{PushError, fetch_target, push},
    worktree::{ancestor, check_merge, head, idle, unmerged, validate},
};
use crate::{
    Hold, Repo,
    commit_message::{self, Prepared},
    config::{
        CONFLICT_RESOLVED, MERGE_COMMIT_MESSAGE, SNAPSHOT_COMMIT_MESSAGE, SYNC_PENDING, SYNC_READY,
        SYNC_UNCHANGED,
    },
    recovery::{CommitEvidence, Operation, Stage},
    state::Store,
    sync_commit::CommitNote,
};

/// 작업 트리를 스냅샷으로 기록하고 업스트림과 통합하거나 푸시한다.
///
/// 통합 중에는 `hold`로 진행 상태를 기록하고, 자동 푸시가 꺼진 충돌 해결 결과는 대기시킨다.
///
/// # Errors
/// 대상 검증, 범위 검사, 상태 기록, Git 작업 또는 충돌 해결이 실패하면 오류를 반환한다.
pub(crate) fn sync_node(
    store: &Store,
    repo: &Repo,
    scope: &crate::tree::Scope<'_>,
    note: &CommitNote,
    mut hold: impl FnMut(Option<Hold>) -> Result<(), String>,
) -> Result<&'static str, String> {
    let root = validate(repo)?;
    idle(root)?;
    let initial_head = head(root)?;
    let incoming = fetch_target(store, root, &repo.target)?;
    scope.check_incoming(&incoming)?;
    if initial_head == incoming {
        validate(repo)?;
        idle(root)?;
        // A snapshot tracks child HEADs, not uncommitted files inside children.
        if git(
            root,
            "check unchanged worktree",
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=dirty",
            ],
        )?
        .is_empty()
        {
            scope.check_snapshot()?;
            if head(root)? != initial_head {
                return Err("sync: HEAD changed".into());
            }
            return Ok(SYNC_UNCHANGED);
        }
    }
    let mut operation = Operation {
        target: repo.target.clone(),
        module: None,
        initial_head: initial_head.clone(),
        current: initial_head,
        incoming: incoming.clone(),
        auto_push: repo.auto_push,
        stage: Stage::Snapshot,
        blocked: false,
        snapshot: None,
    };
    hold(Some(Hold::Active {
        operation: operation.clone(),
    }))?;

    validate(repo)?;
    idle(root)?;
    git(root, "stage snapshot", &["add", "-A", "--"])?;
    scope.check_snapshot()?;
    if !boolean(
        root,
        "snapshot diff",
        &[
            "diff",
            "--cached",
            "--quiet",
            "--ignore-submodules=none",
            "--",
        ],
    )? {
        let parents = [operation.current.as_str()];
        let draft = commit_message::prepare(
            store,
            repo,
            scope,
            "snapshot",
            &parents,
            SNAPSHOT_COMMIT_MESSAGE,
        )?;
        let text = draft.as_ref().map_or(SNAPSHOT_COMMIT_MESSAGE, |m| &m.text);
        let evidence = commit_evidence(store, root, note.message(text), draft.as_ref())?;
        operation.snapshot = Some(evidence.clone());
        hold(Some(Hold::Active {
            operation: operation.clone(),
        }))?;
        if let Some(candidate) = &draft {
            candidate.recheck(repo, scope, &parents)?;
        }
        commit_message::commit(root, "commit snapshot", &evidence.message, draft.is_some())?;
        if draft.is_some() {
            Prepared::verify(root, &head(root)?, &parents, &evidence)?;
        }
    }
    let current = head(root)?;
    operation.current = current.clone();
    operation.stage = Stage::Merge;
    hold(Some(Hold::Active {
        operation: operation.clone(),
    }))?;
    if current == incoming {
        hold(None)?;
        return Ok(SYNC_UNCHANGED);
    }
    if ancestor(root, &current, &incoming)? {
        validate(repo)?;
        idle(root)?;
        if head(root)? != current {
            return Err("fast-forward: HEAD changed".into());
        }
        let planned = scope.plan_commit(&incoming)?;
        operation.stage = Stage::FastForward;
        hold(Some(Hold::Active {
            operation: operation.clone(),
        }))?;
        git(
            root,
            "fast-forward",
            &[
                "merge",
                "--ff-only",
                "--no-squash",
                "--no-edit",
                "--no-autostash",
                "--no-overwrite-ignore",
                &incoming,
            ],
        )?;
        scope.apply(planned)?;
        hold(None)?;
        return Ok(SYNC_READY);
    }
    if ancestor(root, &incoming, &current)? {
        scope.verify_outgoing(&current, &incoming)?;
        publish(repo, &current, &mut hold)?;
        return Ok(SYNC_READY);
    }

    hold(Some(Hold::Active {
        operation: operation.clone(),
    }))?;
    validate(repo)?;
    idle(root)?;
    if head(root)? != current {
        return Err("merge: HEAD changed".into());
    }
    let (status, _) = run(
        root,
        "merge",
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
    if !status.success() && status.code() != Some(1) {
        return Err(failed("merge", status));
    }
    check_merge(root, &current, &incoming)?;
    let index = unmerged(root)?;
    let resolved = !status.success();
    if resolved {
        if index.is_empty() {
            return Err(failed("merge", status));
        }
        operation.stage = Stage::Conflict;
        hold(Some(Hold::Active {
            operation: operation.clone(),
        }))?;
        resolve_conflicts(repo, root, &index, &current, &incoming)?;
    } else if !index.is_empty() {
        return Err("merge: unexpected unresolved index".into());
    }
    scope.apply(scope.plan_merge()?)?;
    let parents = [current.as_str(), incoming.as_str()];
    let kind = if resolved { "conflict-merge" } else { "merge" };
    let draft = commit_message::prepare(store, repo, scope, kind, &parents, MERGE_COMMIT_MESSAGE)?;
    let mut message = note.message(draft.as_ref().map_or(MERGE_COMMIT_MESSAGE, |m| &m.text));
    let mut evidence = None;
    if !resolved || draft.is_some() {
        check_merge(root, &current, &incoming)?;
        let saved = if resolved {
            CommitEvidence {
                tree: draft
                    .as_ref()
                    .expect("prepared conflict message")
                    .tree
                    .clone(),
                message,
            }
        } else {
            commit_evidence(store, root, message, draft.as_ref())?
        };
        message = saved.message.clone();
        operation.stage = if resolved {
            Stage::ConflictMessage(saved.clone())
        } else {
            Stage::CleanMerge(saved.clone())
        };
        hold(Some(Hold::Active { operation }))?;
        evidence = Some(saved);
    }
    if let Some(candidate) = &draft {
        candidate.recheck(repo, scope, &parents)?;
    }
    commit_message::commit(root, "commit merge", &message, draft.is_some())?;
    let merged = head(root)?;
    if draft.is_some()
        && let Some(saved) = evidence
    {
        Prepared::verify(root, &merged, &parents, &saved)?;
    }
    scope.verify_outgoing(&merged, &incoming)?;
    if resolved && !repo.auto_push {
        hold(Some(Hold::Pending {
            commit: merged,
            module: None,
            target: Some(repo.target.clone()),
        }))?;
        return Ok(SYNC_PENDING);
    }
    publish(repo, &merged, &mut hold)?;
    Ok(if resolved {
        CONFLICT_RESOLVED
    } else {
        SYNC_READY
    })
}

fn commit_evidence(
    store: &Store,
    root: &std::path::Path,
    message: String,
    prepared: Option<&Prepared>,
) -> Result<CommitEvidence, String> {
    let token_file = tempfile::NamedTempFile::new_in(store.root())
        .map_err(|_| "cannot create recovery token")?;
    let token = token_file
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid recovery token")?;
    Ok(CommitEvidence {
        tree: match prepared {
            Some(candidate) => candidate.tree.clone(),
            None => line(root, "recovery tree", &["write-tree"])?,
        },
        message: format!("{message}\nRecovery-Token: {token}"),
    })
}

fn publish(
    repo: &Repo,
    commit: &str,
    hold: &mut impl FnMut(Option<Hold>) -> Result<(), String>,
) -> Result<(), String> {
    match push(repo, commit) {
        Ok(()) => hold(None),
        Err(PushError::Transfer(error)) => {
            // Integration is complete. Fail this cycle, but let the next one refetch.
            hold(None)?;
            Err(error)
        }
        Err(PushError::Preflight(error)) => Err(error),
    }
}
