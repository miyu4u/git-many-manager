use super::{Hold, Scope, resume, target};
use crate::{Repo, git};
use crate::{
    recovery::{CommitEvidence, Stage},
    state::{Entry, Store},
    tree::retry_inventory,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn split_tab(row: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = row.iter().position(|b| *b == b'\t')?;
    Some((&row[..at], &row[at + 1..]))
}

// Recompute Git's merge, then compare every index entry against it.  A tracked
// operation's parent IDs alone do not prove that nobody staged unrelated work.
pub(super) fn verify_index(repo: &Repo, current: &str, incoming: &str) -> Result<Vec<u8>, String> {
    let root = &repo.path;
    git::check_merge(root, current, incoming)?;
    let (status, output) = git::run(
        root,
        "retry merge simulation",
        &["merge-tree", "--write-tree", "-z", current, incoming],
    )?;
    if status.code() != Some(1) {
        return Err("retry: cannot reproduce conflicted merge".into());
    }
    let mut fields = output.split(|b| *b == 0);
    let tree = std::str::from_utf8(fields.next().ok_or("retry: missing merge tree")?)
        .map_err(|_| "retry: invalid merge tree")?;
    if !git::oid(tree) {
        return Err("retry: invalid merge tree".into());
    }
    let mut conflicts = Vec::new();
    loop {
        let row = fields.next().ok_or("retry: malformed merge simulation")?;
        if row.is_empty() {
            break;
        }
        conflicts.extend_from_slice(row);
        conflicts.push(0);
    }
    let actual = git::git(root, "retry unmerged", &["ls-files", "--unmerged", "-z"])?;
    if actual.is_empty() || actual != conflicts {
        return Err("retry: conflict index differs from original merge".into());
    }
    let conflict_paths: BTreeSet<Vec<u8>> = actual
        .split(|b| *b == 0)
        .filter(|r| !r.is_empty())
        .map(|r| {
            split_tab(r)
                .map(|(_, p)| p.to_vec())
                .ok_or("retry: malformed index")
        })
        .collect::<Result<_, _>>()?;
    let mut expected = BTreeMap::new();
    let listing = git::git(root, "retry merge tree", &["ls-tree", "-r", "-z", tree])?;
    for row in listing.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let (meta, path) = split_tab(row).ok_or("retry: malformed tree")?;
        if conflict_paths.contains(path) {
            let name = std::str::from_utf8(path).map_err(|_| "retry: non-UTF-8 conflict path")?;
            if name.split('/').any(|part| {
                part.is_empty() || part == "." || part == ".." || part.eq_ignore_ascii_case(".git")
            }) {
                return Err("retry: unsafe conflict path".into());
            }
            let file = root.join(name);
            let meta =
                std::fs::symlink_metadata(&file).map_err(|_| "retry: conflict file missing")?;
            if !meta.file_type().is_file() {
                return Err("retry: unsafe conflict file".into());
            }
            let expected_file = git::git(
                root,
                "retry conflict content",
                &["show", &format!("{tree}:{name}")],
            )?;
            let actual_file =
                std::fs::read(file).map_err(|_| "retry: cannot read conflict file")?;
            let expected_file =
                String::from_utf8(expected_file).map_err(|_| "retry: non-text conflict")?;
            let actual_file =
                String::from_utf8(actual_file).map_err(|_| "retry: non-text conflict")?;
            let expected_file =
                expected_file.replace(&format!("<<<<<<< {current}\n"), "<<<<<<< HEAD\n");
            if expected_file != actual_file {
                return Err("retry: conflict file changed since merge; preserve local work".into());
            }
            continue;
        }
        let mut parts = meta.split(|b| *b == b' ');
        let mode = parts.next().ok_or("retry: malformed tree")?;
        let _kind = parts.next().ok_or("retry: malformed tree")?;
        let oid = parts.next().ok_or("retry: malformed tree")?;
        expected.insert(path.to_vec(), [mode, b" ", oid, b" 0"].concat());
    }
    let index = git::git(root, "retry index", &["ls-files", "--stage", "-z"])?;
    let mut actual_clean = BTreeMap::new();
    for row in index.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let (meta, path) = split_tab(row).ok_or("retry: malformed index")?;
        if !conflict_paths.contains(path) {
            actual_clean.insert(path.to_vec(), meta.to_vec());
        }
    }
    if expected != actual_clean {
        return Err("retry: staged changes differ from original merge".into());
    }
    let changed = git::git(root, "retry worktree", &["diff", "--name-only", "-z", "--"])?;
    if changed
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .any(|p| !conflict_paths.contains(p))
    {
        return Err("retry: unrelated worktree changes".into());
    }
    Ok(actual)
}

/// Retry only a provably unchanged in-progress conflict, otherwise use normal recovery.
pub(crate) fn retry_integration(
    store: &Store,
    repo: &Repo,
    entry: &mut Entry,
) -> Result<(), String> {
    let operation = match &entry.hold {
        Some(Hold::Active { operation }) => operation.clone(),
        _ => return Err("retry: no tracked integration".into()),
    };
    if let Stage::ConflictMessage(evidence) | Stage::ReconcileMessage(evidence) = &operation.stage {
        let child = target(repo, operation.module.as_deref())?;
        if child.target != operation.target {
            return Err("retry: target changed".into());
        }
        git::validate(&child)?;
        if git::check_merge(&child.path, &operation.current, &operation.incoming).is_ok() {
            let prefix = operation.module.as_deref().unwrap_or(Path::new(""));
            retry_inventory(store, repo, Some(prefix))?;
            let scope = Scope {
                store,
                repo,
                prefix,
            };
            if !scope.plan_merge()?.is_empty()
                || git::line(&child.path, "retry tree", &["write-tree"])? != evidence.tree
            {
                return Err("retry: recorded index changed".into());
            }
            let (status, _) = git::run(
                &child.path,
                "retry worktree",
                &["diff", "--quiet", "--ignore-submodules=none", "--"],
            )?;
            if !status.success() {
                return Err("retry: worktree changed".into());
            }
            git::check_merge(&child.path, &operation.current, &operation.incoming)?;
            crate::commit_message::commit(
                &child.path,
                "retry merge commit",
                &evidence.message,
                true,
            )?;
            crate::commit_message::Prepared::verify(
                &child.path,
                &git::head(&child.path)?,
                &[&operation.current, &operation.incoming],
                evidence,
            )?;
        }
        return resume(store, repo, entry);
    }
    if matches!(
        operation.stage,
        Stage::Merge | Stage::Conflict | Stage::Reconcile
    ) && git::head(&target(repo, operation.module.as_deref())?.path)? != operation.current
    {
        return Err("retry: completed integration lacks recorded commit contents".into());
    }
    if !matches!(
        operation.stage,
        Stage::Merge | Stage::Conflict | Stage::Reconcile
    ) {
        return resume(store, repo, entry);
    }
    let child = target(repo, operation.module.as_deref())?;
    if child.target != operation.target
        || ![
            &operation.initial_head,
            &operation.current,
            &operation.incoming,
        ]
        .iter()
        .all(|oid| git::oid(oid))
    {
        return Err("retry: invalid operation evidence".into());
    }
    git::validate(&child)?;
    if !git::ancestor(&child.path, &operation.initial_head, &operation.current)?
        || git::ancestor(&child.path, &operation.current, &operation.incoming)?
        || git::ancestor(&child.path, &operation.incoming, &operation.current)?
    {
        return Err("retry: invalid recorded ancestry".into());
    }
    if matches!(operation.stage, Stage::Reconcile) && operation.initial_head != operation.current {
        return Err("retry: invalid reconcile parents".into());
    }
    // A completed/aborted operation is handled by the existing conservative path.
    if git::check_merge(&child.path, &operation.current, &operation.incoming).is_err() {
        return resume(store, repo, entry);
    }
    let prefix = operation.module.as_deref().unwrap_or(Path::new(""));
    retry_inventory(store, repo, Some(prefix))?;
    let index = verify_index(&child, &operation.current, &operation.incoming)?;
    let scope = Scope {
        store,
        repo,
        prefix,
    };
    scope.check_incoming(&operation.incoming)?;
    git::resolve_conflicts(
        &child,
        &child.path,
        &index,
        &operation.current,
        &operation.incoming,
    )?;
    scope.apply(scope.plan_merge()?)?;
    let parents = [operation.current.as_str(), operation.incoming.as_str()];
    let reconcile = matches!(operation.stage, Stage::Reconcile);
    let fallback = if reconcile {
        "Reconcile pending commit with upstream"
    } else {
        crate::config::MERGE_COMMIT_MESSAGE
    };
    let draft = crate::commit_message::prepare(
        store,
        &child,
        &scope,
        if reconcile {
            "reconcile"
        } else {
            "conflict-merge"
        },
        &parents,
        fallback,
    )?;
    git::check_merge(&child.path, &operation.current, &operation.incoming)?;
    let evidence = CommitEvidence {
        tree: git::line(&child.path, "retry tree", &["write-tree"])?,
        message: draft
            .as_ref()
            .map_or(fallback, |d| d.text.as_str())
            .to_owned(),
    };
    let mut updated = operation.clone();
    updated.stage = if reconcile {
        Stage::ReconcileMessage(evidence.clone())
    } else {
        Stage::ConflictMessage(evidence.clone())
    };
    entry.hold = Some(Hold::Active { operation: updated });
    store.save_entry(repo.id, entry)?;
    if let Some(candidate) = &draft {
        candidate.recheck(&child, &scope, &parents)?;
    }
    git::check_merge(&child.path, parents[0], parents[1])?;
    if git::line(&child.path, "retry tree", &["write-tree"])? != evidence.tree {
        return Err("retry: index changed before commit".into());
    }
    crate::commit_message::commit(&child.path, "retry merge commit", &evidence.message, true)?;
    crate::commit_message::Prepared::verify(
        &child.path,
        &git::head(&child.path)?,
        &parents,
        &evidence,
    )?;
    resume(store, repo, entry)
}
