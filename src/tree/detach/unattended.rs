use super::{Parents, Scope, automation, check_inventory, checkout_tree, inspect, recover};
use crate::{Hold, git, state::Store, submodules};

/// 동기화 전에 등록된 분리 자식의 검증 가능한 드리프트를 복구한다.
/// 호출자는 저장소 잠금을 보유하지 않아야 한다. 등록 잠금과 저장소 잠금을 순서대로 얻는다.
/// 깨끗하고 부모 gitlink와 일치하는 분리 자식은 그대로 둔다.
///
/// # Errors
/// 잠금, 등록 정보, 복구 증거 또는 커밋 이력을 확인할 수 없으면 오류를 반환한다.
pub(crate) fn repair(store: &Store, id: u64) -> Result<(), String> {
    if store
        .registry()?
        .repos
        .iter()
        .find(|repo| repo.id == id)
        .is_some_and(|repo| repo.modules.is_empty())
    {
        return Ok(());
    }
    let _registry = store
        .lock(crate::config::REGISTRY_LOCK)?
        .ok_or("registry is busy")?;
    let mut registry = store.registry()?;
    let _guard = crate::lock_repo(store, id)?;
    let mut entry = store.entry(id)?;
    if entry.hold.is_some() && !matches!(entry.hold, Some(Hold::Detach { .. })) {
        return Ok(());
    }
    loop {
        let repo = registry
            .repos
            .iter_mut()
            .find(|repo| repo.id == id)
            .ok_or("repository is no longer registered")?;
        let discovered = submodules::discover(&repo.path)?;
        let held = match &entry.hold {
            Some(Hold::Detach { module, .. }) => Some(module.clone()),
            _ => None,
        };
        let mut candidate = held;
        if candidate.is_none() {
            for registered in &repo.modules {
                let actual = discovered
                    .iter()
                    .find(|m| m.path == registered.path)
                    .ok_or("registered submodule topology changed")?;
                if actual.target.is_some() {
                    continue;
                }
                let root = repo.path.join(&registered.path);
                let parents = Parents::read(repo, &registered.path)?;
                if registered.target.is_some()
                    || git::head(&root)? != parents.head
                    || parents.head != parents.index
                    || !inspect::work(&root)?.is_empty()
                {
                    candidate = Some(registered.path.clone());
                    break;
                }
            }
        }
        let Some(module) = candidate else {
            return Ok(());
        };
        let slot = repo
            .modules
            .iter()
            .position(|m| m.path == module)
            .ok_or("registered submodule topology changed")?;
        let attached_by_rebase = if entry.hold.is_none() {
            prepare_checkout(store, repo, slot)
                .map_err(|e| format!("submodule {}: {e}", module.display()))?
        } else {
            false
        };
        if !attached_by_rebase {
            recover(store, repo, &module, &mut entry)
                .map_err(|e| format!("submodule {}: {e}", module.display()))?;
        }
        // Persist registration before clearing the durable receipt; either write can be retried.
        store.save_registry(&registry)?;
        entry.hold = None;
        store.save_entry(id, &entry)?;
    }
}

/// 등록된 rebase를 이어가거나 브랜치 이동 전 분리된 작업을 커밋으로 보존한다.
fn prepare_checkout(store: &Store, repo: &mut crate::Repo, slot: usize) -> Result<bool, String> {
    let module = repo.modules[slot].path.clone();
    let root = repo.path.join(&module);
    let rebasing = automation::pending_rebase(&root)?;
    check_inventory(store, repo, slot, rebasing)?;
    let parents = Parents::read(repo, &module)?;
    if parents.head != parents.index {
        return Err("the parent index records a different gitlink".into());
    }
    let scope = Scope {
        store,
        repo,
        prefix: &module,
    };
    if rebasing {
        let upstream = inspect::remote_main(store, &root)?;
        automation::continue_rebase(store, repo, &scope, &root, &upstream, slot, &parents)?;
        git::idle(&root)?;
        let target =
            check_inventory(store, repo, slot, false)?.ok_or("rebase did not attach main")?;
        let head = git::head(&root)?;
        checkout_tree(&scope, &head)?;
        if !git::ancestor(&root, &parents.head, &head)? || Parents::read(repo, &module)? != parents
        {
            return Err("rebased history differs from the recorded parent link".into());
        }
        repo.modules[slot].target = Some(target);
        repo.modules[slot].endpoint.clear();
        return Ok(true);
    }
    let local = inspect::Local::read(&root)?;
    if !inspect::work(&root)?.is_empty() && !super::attaches_in_place(&local, &local.head) {
        if !git::ancestor(&root, &parents.head, &local.head)? {
            return Err("detached HEAD does not include the recorded parent link".into());
        }
        if let Some(main) = &local.main
            && !git::ancestor(&root, main, &local.head)?
        {
            return Err("detached HEAD does not include local main".into());
        }
        inspect::available(&root, false)?;
        automation::snapshot(&scope, &root)?;
    }
    Ok(false)
}
