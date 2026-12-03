use super::{Scope, inventory, target};
use crate::{
    Hold, Repo, git,
    state::{Entry, Store},
    tree::reconcile,
};
use std::path::Path;

// Inspect the actual push endpoint, not just the possibly different fetch endpoint.
#[derive(PartialEq, Eq)]
enum Publication {
    Published,
    Ahead,
    Diverged,
}

fn publication(
    store: &Store,
    repo: &Repo,
    commit: &str,
    scope: &Scope<'_>,
) -> Result<Publication, String> {
    let upstream = git::fetch_target(store, &repo.path, &repo.target)?;
    let url = git::endpoint(&repo.path, &repo.target.remote, true)?;
    let row = git::line(
        &repo.path,
        "publication remote ref",
        &[
            "ls-remote",
            "--exit-code",
            "--refs",
            "--",
            &url,
            &repo.target.upstream,
        ],
    )?;
    let (remote_oid, remote_ref) = row
        .split_once('\t')
        .ok_or("publication: invalid remote ref")?;
    if !git::oid(remote_oid) || remote_ref != repo.target.upstream || upstream != remote_oid {
        return Err("publication: fetch and push refs differ or changed".into());
    }
    if git::ancestor(&repo.path, commit, &upstream)? {
        return Ok(Publication::Published);
    }
    if !git::ancestor(&repo.path, &upstream, commit)? {
        return Ok(Publication::Diverged);
    }
    scope.verify_outgoing(commit, &upstream)?;
    Ok(Publication::Ahead)
}

/// Publish an exact pending commit, or reconcile only a verified divergence.
pub(crate) fn publish_or_reconcile(
    store: &Store,
    repo: &Repo,
    entry: &mut Entry,
) -> Result<(), String> {
    let (commit, module, saved) = match &entry.hold {
        Some(Hold::Pending {
            commit,
            module,
            target,
        }) => (commit.clone(), module.clone(), target.clone()),
        Some(Hold::Publishing {
            commit,
            module,
            target,
        }) => (commit.clone(), module.clone(), Some(target.clone())),
        _ => return Err("retry: no pending publication".into()),
    };
    let child = target(repo, module.as_deref())?;
    if !git::oid(&commit) || saved.as_ref() != Some(&child.target) {
        return Err("retry: invalid publication evidence".into());
    }
    inventory(store, repo)?;
    git::validate(&child)?;
    git::idle(&child.path)?;
    if git::head(&child.path)? != commit {
        return Err("retry: pending HEAD changed".into());
    }
    reconcile::clean(&child.path)?;
    let scope = Scope {
        store,
        repo,
        prefix: module.as_deref().unwrap_or(Path::new("")),
    };
    let already = match publication(store, &child, &commit, &scope)? {
        Publication::Diverged => return reconcile::reconcile(store, repo, entry),
        Publication::Published => true,
        Publication::Ahead => false,
    };
    if !matches!(entry.hold, Some(Hold::Publishing { .. })) {
        entry.hold = Some(Hold::Publishing {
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
    entry.last = Some("published".into());
    store.save_entry(repo.id, entry)
}
