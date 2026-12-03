use super::{MAIN, Scope, checkout_tree, inspect};
use crate::{Repo, git, state::Store};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(PartialEq)]
struct Rebase {
    directory: PathBuf,
    original: String,
    onto: String,
    patch: String,
    current: String,
    todo: Vec<u8>,
    done: Vec<u8>,
}

fn git_path(root: &Path, name: &str) -> Result<PathBuf, String> {
    let output = git::line(
        root,
        "rebase path",
        &["rev-parse", "--path-format=absolute", "--git-path", name],
    )?;
    let path = PathBuf::from(output);
    if !path.is_absolute() {
        return Err("rebase path is not absolute".into());
    }
    Ok(path)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !meta.is_file() || meta.len() > 1_048_576 {
        return Err("invalid rebase metadata file".into());
    }
    fs::read(path).map_err(|error| error.to_string())
}

fn read_id(directory: &Path, key: &str) -> Result<String, String> {
    let text = String::from_utf8(read(&directory.join(key))?).map_err(|error| error.to_string())?;
    let id = text.trim_end_matches('\n');
    if !git::oid(id) {
        return Err(format!("invalid rebase {key}"));
    }
    Ok(id.to_owned())
}

fn rebase(root: &Path) -> Result<Option<Rebase>, String> {
    let directory = git_path(root, "rebase-merge")?;
    match fs::symlink_metadata(&directory) {
        Ok(meta) if meta.is_dir() => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        _ => return Err("invalid rebase state directory".into()),
    }
    if read(&directory.join("head-name"))? != b"refs/heads/main\n" {
        return Err("rebase target is not the registered main branch".into());
    }
    let original = read_id(&directory, "orig-head")?;
    if inspect::direct_ref(root, MAIN)?.as_deref() != Some(&original) {
        return Err("local main changed during rebase".into());
    }
    let todo = read(&directory.join("git-rebase-todo"))?;
    for line in todo.split(|byte| *byte == b'\n') {
        let line = line.trim_ascii_start();
        let verb = line
            .split(|byte| byte.is_ascii_whitespace())
            .next()
            .unwrap_or_default();
        if !verb.is_empty()
            && !verb.starts_with(b"#")
            && !matches!(verb, b"pick" | b"p" | b"drop" | b"d")
        {
            return Err("automatic continuation supports pick and drop rebase steps".into());
        }
    }
    let patch = git::line(
        root,
        "reapplied commit",
        &["rev-parse", "--verify", "REBASE_HEAD"],
    )?;
    if !git::oid(&patch) {
        return Err("invalid REBASE_HEAD".into());
    }
    Ok(Some(Rebase {
        original,
        onto: read_id(&directory, "onto")?,
        current: git::head(root)?,
        patch,
        todo,
        done: read(&directory.join("done"))?,
        directory,
    }))
}

pub(super) fn pending_rebase(root: &Path) -> Result<bool, String> {
    rebase(root).map(|state| state.is_some())
}

fn unmerged(root: &Path) -> Result<Vec<u8>, String> {
    git::git(
        root,
        "unmerged rebase paths",
        &["ls-files", "--unmerged", "-z", "--"],
    )
}

pub(super) fn continue_rebase(
    store: &Store,
    repo: &Repo,
    scope: &Scope<'_>,
    root: &Path,
    upstream: &str,
    slot: usize,
    parents: &inspect::Parents,
) -> Result<(), String> {
    let initial = rebase(root)?.ok_or("recorded rebase is absent")?;
    if !git::ancestor(root, &initial.onto, upstream)?
        || !git::ancestor(root, &parents.head, &initial.onto)?
    {
        return Err(
            "rebase base does not preserve the verified upstream and parent gitlink history".into(),
        );
    }
    for _ in 0..128 {
        let Some(current) = rebase(root)? else {
            return Ok(());
        };
        if current.original != initial.original || current.onto != initial.onto {
            return Err("rebase identity changed while continuing".into());
        }
        let verify = || {
            super::check_inventory(store, repo, slot, true)?;
            if rebase(root)?.as_ref() != Some(&current)
                || &inspect::Parents::read(repo, &repo.modules[slot].path)? != parents
            {
                return Err("recorded rebase state changed".into());
            }
            Ok(())
        };
        let index = unmerged(root)?;
        if !index.is_empty() {
            git::resolve_rebase_conflicts(
                repo,
                root,
                &index,
                &current.current,
                &current.patch,
                verify,
            )?;
        }
        verify()?;
        scope.check_snapshot()?;
        let (status, _) = git::run(root, "continue recorded rebase", &["rebase", "--continue"])?;
        if status.success() {
            return Ok(());
        }
        if rebase(root)?.as_ref() == Some(&current) || unmerged(root)?.is_empty() {
            return Err(
                "rebase continuation could not advance; inspect the preserved operation".into(),
            );
        }
    }
    Err("rebase exceeded the automatic continuation limit".into())
}

pub(super) fn snapshot(scope: &Scope<'_>, root: &Path) -> Result<(), String> {
    git::idle(root)?;
    scope.check_snapshot()?;
    git::git(root, "stage detached changes", &["add", "-A", "--"])?;
    scope.check_snapshot()?;
    let (status, _) = git::run(
        root,
        "detached snapshot diff",
        &["diff", "--cached", "--quiet", "--"],
    )?;
    match status.code() {
        Some(0) => {}
        Some(1) => {
            git::git(
                root,
                "commit detached changes",
                &["commit", "-m", "Snapshot detached submodule changes"],
            )?;
        }
        _ => return Err("cannot inspect staged detached changes".into()),
    }
    checkout_tree(scope, &git::head(root)?)
}
