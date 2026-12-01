mod inspect;
mod transition;

use super::{Scope, inventory_manifests, parent, schema};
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

/// 승인 시점의 입력을 보존한다. 결과 OID만 같아서는 중단된 복구로 인정하지 않는다.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Plan {
    context: Context,
    start: Local,
    result: String,
}

/// 경계가 있는 JSON 직렬화의 Git blob ID를 계산한다. 객체나 참조는 쓰지 않는다.
fn digest(root: &Path, value: impl Serialize) -> Result<String, String> {
    let mut file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    serde_json::to_writer(file.as_file_mut(), &value).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    git::line(
        root,
        "review token",
        &[
            "hash-object",
            "--no-filters",
            "--",
            file.path().to_str().ok_or("invalid temporary path")?,
        ],
    )
}

/// 등록된 토폴로지를 유지하며 지정한 자식의 분리 상태 또는 검증된 main만 허용한다.
fn check_inventory(store: &Store, repo: &Repo, slot: usize) -> Result<Option<git::Target>, String> {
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
        return Err(
            "selected branch, upstream or pinned origin endpoints changed; inspect manually".into(),
        );
    }
    if repo.modules.iter().any(|m| {
        m.path != registered.path && registered.path.starts_with(&m.path) && m.target.is_none()
    }) {
        return Err("detached ancestor; recover the ancestor first and preview again".into());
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
    inventory_manifests(store, repo)?;
    Ok(actual.target.clone())
}

/// 체크아웃할 커밋이 등록 스키마 및 현재 자식 체크아웃과 같은 토폴로지인지 확인한다.
fn checkout_tree(scope: &Scope<'_>, revision: &str) -> Result<(), String> {
    let root = scope.root();
    scope.check_schema(&schema(&root, revision)?)?;
    let links = submodules::tree_links(&root, revision)?;
    if links != submodules::index_links(&root)? {
        return Err(
            "checkout would change nested gitlinks; align and review the subtree manually".into(),
        );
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

/// 등록 루트와 자식을 잠그고 검토 결과 또는 로컬 적용 결과를 반환한다.
/// 게시를 재개하기 전에 등록 정보를 저장하고 지속된 복구 보류를 해제한다.
///
/// # Errors
/// 경합, 다른 보류, 변경된 복구 증거 또는 저장 실패는 오류로 반환한다.
pub(crate) fn run(
    store: &Store,
    path: &Path,
    module: &Path,
    apply: Option<&str>,
) -> Result<String, String> {
    let path = crate::resolve_path(path)?;
    let _registry = store
        .lock(crate::config::REGISTRY_LOCK)?
        .ok_or("registry is busy")?;
    let mut registry = store.registry()?;
    let repo = registry
        .repos
        .iter_mut()
        .find(|repo| repo.path == path)
        .ok_or("specify the registered root working tree")?;
    let id = repo.id;
    let _guard = crate::lock_repo(store, id)?;
    let mut entry = store.entry(id)?;
    let before = repo.modules.clone();
    let report = recover(store, repo, module, apply, &mut entry)?;
    if repo.modules != before {
        store.save_registry(&registry)?;
    }
    if apply.is_some() && matches!(entry.hold, Some(Hold::Detach { .. })) {
        entry.hold = None;
        store.save_entry(id, &entry)?;
    }
    Ok(report)
}

/// 분리된 등록 자식의 복구 계획을 표시하고, `apply`가 계획의 토큰과 같을 때만 적용한다.
/// 호출자는 등록 잠금과 루트 잠금을 보유하고 기존 보류가 없음을 확인해야 한다.
/// 반환된 문자열은 CLI 결과다. 변경된 `repo.modules`는 잠금을 놓기 전에 저장해야 한다.
///
/// # Errors
/// 등록 정보, 원격, 작업 트리 또는 승인 증거가 다르거나 이력 보존을 입증할 수 없으면
/// 사유와 수동 조치를 반환한다. 원격 푸시와 부모 gitlink 변경은 수행하지 않는다.
fn recover(
    store: &Store,
    repo: &mut Repo,
    module: &Path,
    apply: Option<&str>,
    entry: &mut Entry,
) -> Result<String, String> {
    let saved = match &entry.hold {
        None => None,
        Some(Hold::Detach { module: held, plan }) if held == module => Some(plan.as_ref()),
        _ => {
            return Err(
                "existing recovery hold; inspect status --json and resolve it first".into(),
            );
        }
    };
    let slot = repo
        .modules
        .iter()
        .position(|m| m.path.as_os_str() == module.as_os_str())
        .ok_or("specify the exact registered, root-relative submodule path")?;
    let root = repo.path.join(module);
    let actual = check_inventory(store, repo, slot)?;
    let local = Local::read(&root)?;
    let registered = repo.modules[slot].target.is_some();
    let guard = format!("refs/git-many-manager/detach/{}-{slot}", repo.id);
    // 완료된 등록은 실제 브랜치·업스트림·양방향 주소만 확인한다. fetch나 ref 갱신은 없다.
    let protected = inspect::direct_ref(&root, &guard)?;
    if protected.is_some() && protected.as_ref() != saved.map(|p| &p.start.head) {
        return Err(format!(
            "unrecognized safety ref {guard}; preserve it and inspect manually"
        ));
    }
    if registered && actual.is_some() && saved.is_none() {
        inspect::available(&root, true)?;
        if git::tracking_destination(&root, "origin", MAIN)?.is_none() {
            return Err(
                "origin no longer maps main; restore the reviewed fetch configuration".into(),
            );
        }
        return Ok(format!(
            "path: {}\nalready registered: main tracks origin/main",
            root.display()
        ));
    }
    if actual.is_some() && saved.is_none() {
        return Err(
            "unexpected attached main without a reviewed recovery receipt; inspect manually".into(),
        );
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
        return Err(
            "origin/main maps into the recovery safety refs; correct the fetch refspec".into(),
        );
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
            "{evidence}\nattached state differs from the durable recovery receipt; preserve it and inspect manually"
        ));
    }
    let start = resumable.map_or(&local, |p| &p.start);
    let (kind, result) = relation(&root, &start.head, &context.upstream)?;
    let report = format!(
        "{evidence}\nreviewed detached HEAD: {}\nverified origin/main: {}\nrelation: {kind}",
        start.head, context.upstream
    );
    let prepare = || -> Result<&str, String> {
        if !work.is_empty() {
            return Err(
                "preserve uncommitted work; commit or move it aside and preview again".into(),
            );
        }
        git::idle(&root)?;
        inspect::available(&root, actual.is_some())?;
        if context.parents.head != context.parents.index {
            return Err(
                "parent has a staged gitlink change; review it manually before recovery".into(),
            );
        }
        let result = result.ok_or_else(|| format!(
            "while detached in this module, save a branch at {}, then git merge --no-ff --no-overwrite-ignore {}; resolve conflicts, git add the resolved paths and git commit (or git merge --abort); preview again",
            start.head, context.upstream
        ))?;
        if !git::ancestor(&root, &context.parents.head, result)? {
            return Err("parent gitlink history is not included; inspect and integrate it manually on detached HEAD, then preview again".into());
        }
        if let Some(main) = &start.main
            && !git::ancestor(&root, main, result)?
        {
            return Err(format!(
                "local main {main} would lose history; merge it on detached HEAD, review the result and preview again"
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
    let token = digest(&root, &plan)?;
    let Some(approval) = apply else {
        return Ok(format!("{report}\ntoken: {token}"));
    };
    if approval != token {
        return Err(format!("{report}\nstale review token; preview again"));
    }
    // 원격 객체를 tracking ref로 반영하기 전 등록 정보와 승인된 OID를 다시 대조한다.
    if check_inventory(store, repo, slot)? != actual
        || Parents::read(repo, module)? != plan.context.parents
        || Local::read(&root)? != local
        || inspect::remote_main(store, &root)? != plan.context.upstream
        || git::tracking_destination(&root, "origin", MAIN)?.as_ref()
            != Some(&plan.context.tracking)
    {
        return Err("recovery inputs changed before apply; preview again".into());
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
        return Err("remote main changed before apply; preview again".into());
    }
    transition::apply(&root, &guard, &plan, actual.is_some())?;
    let attached = check_inventory(store, repo, slot)?.ok_or("recovery did not attach main")?;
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
        return Err(
            "recovery evidence changed after checkout; preserve the receipt and inspect manually"
                .into(),
        );
    }
    transition::release(&root, &guard, &plan)?;
    repo.modules[slot].target = Some(attached);
    repo.modules[slot].endpoint.clear();
    Ok(format!(
        "{report}\nrecovered: main at {} tracks origin/main (not pushed)",
        plan.result
    ))
}
