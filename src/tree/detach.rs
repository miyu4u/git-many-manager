mod automation;
mod inspect;
mod transition;
mod unattended;
pub(crate) use unattended::repair as repair_detached;

use super::{Scope, manifest_inventory, parent, schema};
use crate::{
    Hold, Repo, git,
    state::{Entry, Store},
    submodules,
};
use inspect::{Local, Parents};
use serde::{Deserialize, Serialize};
use std::{io::Write, path::Path};

const MAIN: &str = "refs/heads/main";

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Context {
    registration: String,
    parents: Parents,
    upstream: String,
    tracking: String,
}

/// 브랜치 전환 전에 입력과 전환 대상 OID를 함께 저장한다.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Plan {
    context: Context,
    start: Local,
    result: String,
}

/// JSON으로 직렬화한 등록 입력의 Git blob ID를 계산한다.
fn digest(root: &Path, value: impl Serialize) -> Result<String, String> {
    let mut file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    serde_json::to_writer(file.as_file_mut(), &value).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    git::line(
        root,
        "recovery identity",
        &[
            "hash-object",
            "--no-filters",
            "--",
            file.path().to_str().ok_or("invalid temporary path")?,
        ],
    )
}

/// 등록된 토폴로지를 유지하며 지정한 자식의 분리 상태 또는 검증된 main만 허용한다.
fn check_inventory(
    store: &Store,
    repo: &Repo,
    slot: usize,
    rebasing: bool,
) -> Result<Option<git::Target>, String> {
    git::validate(repo)?;
    let registered = &repo.modules[slot];
    let discovered = submodules::discover(&repo.path)?;
    let actual = discovered
        .get(slot)
        .filter(|m| m.path == registered.path)
        .ok_or("registered submodule topology changed")?;
    let endpoint = if let Some(target) = &registered.target {
        if target.branch != MAIN || target.remote != "origin" || target.upstream != MAIN {
            return Err(
                "registered target is not main tracking origin/main; do not repurpose it".into(),
            );
        }
        &target.endpoints
    } else {
        &registered.endpoint
    };
    let matches = match &actual.target {
        Some(t) => {
            t.branch == MAIN
                && t.remote == "origin"
                && t.upstream == MAIN
                && &t.endpoints == endpoint
                && registered.target.as_ref().is_none_or(|r| r == t)
        }
        None => &actual.endpoint == endpoint,
    };
    if !matches || !git::oid(endpoint) {
        return Err("branch, upstream or origin endpoints differ from the registration".into());
    }
    if repo.modules.iter().any(|m| {
        m.path != registered.path && registered.path.starts_with(&m.path) && m.target.is_none()
    }) {
        return Err("an ancestor is also detached".into());
    }
    // inventory는 선택한 한 항목 외에는 기존 등록 정보와 완전히 일치해야 통과한다.
    if discovered.len() != repo.modules.len()
        || discovered
            .iter()
            .zip(&repo.modules)
            .enumerate()
            .any(|(i, (found, expected))| i != slot && found != expected)
    {
        return Err("another registered submodule changed; inspect the registration".into());
    }
    manifest_inventory(store, repo, rebasing.then_some(registered.path.as_path()))?;
    Ok(actual.target.clone())
}

/// 체크아웃할 커밋이 등록 스키마 및 현재 자식 체크아웃과 같은 토폴로지인지 확인한다.
fn checkout_tree(scope: &Scope<'_>, revision: &str) -> Result<(), String> {
    let root = scope.root();
    scope.check_schema(&schema(&root, revision)?)?;
    let links = submodules::tree_links(&root, revision)?;
    if links != submodules::index_links(&root)? {
        return Err("candidate checkout changes nested gitlinks".into());
    }
    Ok(())
}

fn relation<'a>(
    root: &Path,
    head: &'a str,
    remote: &'a str,
) -> Result<(&'static str, Option<&'a str>), String> {
    Ok(if head == remote {
        ("equal", Some(head))
    } else if git::ancestor(root, remote, head)? {
        ("ahead", Some(head))
    } else if git::ancestor(root, head, remote)? {
        ("behind", Some(remote))
    } else {
        ("diverged", None)
    })
}

/// 기록된 입력을 대조하고 로컬 추적 브랜치에 연결한다.
fn recover(
    store: &Store,
    repo: &mut Repo,
    module: &Path,
    entry: &mut Entry,
) -> Result<String, String> {
    let saved = match &entry.hold {
        None => None,
        Some(Hold::Detach { module: held, plan }) if held == module => Some(plan.as_ref()),
        _ => {
            return Err("another recorded operation is in progress".into());
        }
    };
    let slot = repo
        .modules
        .iter()
        .position(|m| m.path.as_os_str() == module.as_os_str())
        .ok_or("specify the exact registered, root-relative submodule path")?;
    let root = repo.path.join(module);
    let actual = check_inventory(store, repo, slot, false)?;
    let local = Local::read(&root)?;
    let registered = repo.modules[slot].target.is_some();
    let guard = format!("refs/git-many-manager/detach/{}-{slot}", repo.id);
    // 완료된 등록은 실제 브랜치·업스트림·양방향 주소만 확인한다. fetch나 ref 갱신은 없다.
    let protected = inspect::direct_ref(&root, &guard)?;
    if protected.is_some() && protected.as_ref() != saved.map(|p| &p.start.head) {
        return Err(format!("recorded recovery ref differs: {guard}"));
    }
    if registered && actual.is_some() && saved.is_none() {
        inspect::available(&root, true)?;
        if git::tracking_destination(&root, "origin", MAIN)?.is_none() {
            return Err("origin fetch configuration has no main mapping".into());
        }
        return Ok(format!(
            "path: {}\nalready registered: main tracks origin/main",
            root.display()
        ));
    }
    if actual.is_some() && saved.is_none() {
        return Err("attached main has no matching recovery record".into());
    }
    let parents = Parents::read(repo, module)?;
    let work = inspect::work(&root)?;
    let evidence = format!(
        "path: {}\nHEAD: {}\nparent HEAD gitlink: {}\nparent index gitlink: {}\nlocal main: {}\nlocal work: {}",
        root.display(),
        local.head,
        parents.head,
        parents.index,
        local.main.as_deref().unwrap_or("absent"),
        if work.is_empty() { "clean" } else { &work },
    );
    let upstream = inspect::remote_main(store, &root)
        .map_err(|e| format!("{evidence}\nverified origin/main: unavailable\n{e}"))?;
    let tracking = git::tracking_destination(&root, "origin", MAIN)?
        .ok_or("origin fetch refspec does not map main; review tracking configuration")?;
    if tracking.starts_with("refs/git-many-manager/") {
        return Err("origin/main maps into recovery refs".into());
    }
    // 등록 저장 직후 중단되어도 같은 계획을 검증할 수 있게 선택한 자식의 표현만 정규화한다.
    let mut identity = repo.clone();
    if let Some(target) = identity.modules[slot].target.take() {
        identity.modules[slot].endpoint = target.endpoints;
    }
    let context = Context {
        registration: digest(
            &root,
            ("recover-detached-v1", store.root(), identity, module),
        )?,
        parents,
        upstream,
        tracking,
    };
    let resumable = saved.filter(|plan| {
        plan.context == context
            && local.matches_transition(&plan.start, &plan.result, actual.is_some())
    });
    if (actual.is_some() || protected.is_some()) && resumable.is_none() {
        return Err(format!(
            "{evidence}\nattached state differs from the recovery record"
        ));
    }
    let start = resumable.map_or(&local, |p| &p.start);
    let (kind, result) = relation(&root, &start.head, &context.upstream)?;
    let report = format!(
        "{evidence}\nrecorded detached HEAD: {}\nverified origin/main: {}\nrelation: {kind}",
        start.head, context.upstream
    );
    let prepare = || -> Result<&str, String> {
        git::idle(&root)?;
        inspect::available(&root, actual.is_some())?;
        if context.parents.head != context.parents.index {
            return Err("the parent index records a different gitlink".into());
        }
        let result = resumable.map_or_else(
            || {
                if work.is_empty() {
                    result.unwrap_or(&start.head)
                } else {
                    &start.head
                }
            },
            |plan| &plan.result,
        );
        if !work.is_empty() && !attaches_in_place(start, result) {
            return Err("the checkout contains changes and the transition would move HEAD".into());
        }
        if !git::ancestor(&root, &context.parents.head, result)? {
            return Err("the candidate tip does not contain the parent gitlink history".into());
        }
        if let Some(main) = &start.main
            && !git::ancestor(&root, main, result)?
        {
            return Err(format!(
                "the candidate tip does not contain local main {main}"
            ));
        }
        let scope = Scope {
            store,
            repo,
            prefix: module,
        };
        checkout_tree(&scope, result)?;
        if let Some(main) = &start.main
            && main != result
        {
            checkout_tree(&scope, main)?;
        }
        Ok(result)
    };
    let result = prepare().map_err(|e| format!("{report}\n{e}"))?.to_owned();
    let plan = Plan {
        start: start.clone(),
        result,
        context,
    };
    // 원격 객체를 tracking ref로 반영하기 전 등록 정보와 기록한 OID를 다시 대조한다.
    if check_inventory(store, repo, slot, false)? != actual
        || Parents::read(repo, module)? != plan.context.parents
        || Local::read(&root)? != local
        || inspect::remote_main(store, &root)? != plan.context.upstream
        || git::tracking_destination(&root, "origin", MAIN)?.as_ref()
            != Some(&plan.context.tracking)
    {
        return Err("recovery inputs changed before checkout".into());
    }
    if resumable.is_none() {
        entry.hold = Some(Hold::Detach {
            module: module.into(),
            plan: Box::new(plan.clone()),
        });
        store.save_entry(repo.id, entry)?;
    }
    if inspect::direct_ref(&root, &plan.context.tracking)?.as_ref() != Some(&plan.context.upstream)
        && git::fetch(store, &root, "origin", MAIN)? != plan.context.upstream
    {
        return Err("remote main changed before checkout".into());
    }
    transition::apply(&root, &guard, &plan, actual.is_some())?;
    let attached =
        check_inventory(store, repo, slot, false)?.ok_or("recovery did not attach main")?;
    if git::head(&root)? != plan.result
        || Parents::read(repo, module)? != plan.context.parents
        || inspect::remote_main(store, &root)? != plan.context.upstream
        || inspect::direct_ref(&root, &plan.context.tracking)?.as_ref()
            != Some(&plan.context.upstream)
        || git::line(
            &root,
            "recovered upstream",
            &["rev-parse", "--symbolic-full-name", "main@{upstream}"],
        )? != plan.context.tracking
    {
        return Err("checkout differs from the recorded transition".into());
    }
    transition::release(&root, &guard, &plan)?;
    repo.modules[slot].target = Some(attached);
    repo.modules[slot].endpoint.clear();
    Ok(format!(
        "{report}\nrecovered: main at {} tracks origin/main (not pushed)",
        plan.result
    ))
}

/// 이동 없이 브랜치 이름만 연결하는 전환인지 확인한다.
fn attaches_in_place(start: &Local, result: &str) -> bool {
    start.head == result && start.main.as_deref().is_none_or(|main| main == result)
}
