use super::{
    command::{boolean, failed, git, run},
    conflict::resolve_conflicts,
    remote::{fetch_target, push},
    worktree::{ancestor, check_merge, head, idle, unmerged, validate},
};
use crate::{
    Hold, Repo,
    config::{
        CONFLICT_RESOLVED, MERGE_COMMIT_MESSAGE, SNAPSHOT_COMMIT_MESSAGE, SYNC_PENDING, SYNC_READY,
        SYNC_UNCHANGED,
    },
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
    let incoming = fetch_target(store, root, &repo.target)?;
    scope.check_incoming(&incoming)?;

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
        git(
            root,
            "commit snapshot",
            &["commit", "-m", &note.message(SNAPSHOT_COMMIT_MESSAGE)],
        )?;
    }
    let current = head(root)?;
    if current == incoming {
        return Ok(SYNC_UNCHANGED);
    }
    if ancestor(root, &current, &incoming)? {
        validate(repo)?;
        idle(root)?;
        if head(root)? != current {
            return Err("fast-forward: HEAD changed".into());
        }
        let planned = scope.plan_commit(&incoming)?;
        if !planned.is_empty() {
            hold(Some(Hold::Integrating))?;
        }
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
        if !planned.is_empty() {
            scope.apply(planned)?;
            hold(None)?;
        }
        return Ok(SYNC_READY);
    }
    if ancestor(root, &incoming, &current)? {
        scope.verify_outgoing(&current, &incoming)?;
        push(repo, &current)?;
        return Ok(SYNC_READY);
    }

    hold(Some(Hold::Integrating))?;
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
        resolve_conflicts(repo, root, &index, &current, &incoming)?;
    } else if !index.is_empty() {
        return Err("merge: unexpected unresolved index".into());
    }
    scope.apply(scope.plan_merge()?)?;
    git(
        root,
        "commit merge",
        &["commit", "-m", &note.message(MERGE_COMMIT_MESSAGE)],
    )?;
    let merged = head(root)?;
    scope.verify_outgoing(&merged, &incoming)?;
    if resolved && !repo.auto_push {
        hold(Some(Hold::Pending {
            commit: merged,
            module: None,
        }))?;
        return Ok(SYNC_PENDING);
    }
    push(repo, &merged)?;
    hold(None)?;
    Ok(if resolved {
        CONFLICT_RESOLVED
    } else {
        SYNC_READY
    })
}
