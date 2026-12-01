use super::{at, detached_clean, index_schema, parent, schema};
use crate::{
    Repo,
    config::MAX_UNPUBLISHED_COMMITS,
    git,
    state::Store,
    submodules::{self, Module},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

type Links = BTreeMap<PathBuf, String>;

pub(crate) struct Scope<'a> {
    pub(super) store: &'a Store,
    pub(super) repo: &'a Repo,
    pub(super) prefix: &'a Path,
}

pub(crate) struct Checkout {
    path: PathBuf,
    before: String,
    after: String,
}

impl Scope<'_> {
    /// 등록 루트의 절대 경로를 반환한다.
    pub(crate) fn registration_root(&self) -> &Path {
        &self.repo.path
    }

    /// 루트 기준 모듈 경로를 반환한다.
    pub(crate) fn module_prefix(&self) -> &Path {
        self.prefix
    }
    /// 현재 범위의 작업 트리 경로를 반환한다.
    pub(super) fn root(&self) -> PathBuf {
        self.repo.path.join(self.prefix)
    }
    /// 발견한 선언 파일 식별자가 등록 시점과 일치하는지 확인한다.
    ///
    /// # Errors
    /// 등록된 식별자와 다르면 오류를 반환한다.
    pub(super) fn check_schema(&self, found: &[u8]) -> Result<(), String> {
        if self
            .repo
            .schemas
            .get(self.prefix)
            .map(Vec::as_slice)
            .unwrap_or_default()
            != found
        {
            return Err(
                "submodule manifest changed; review the configuration before re-registering".into(),
            );
        }
        Ok(())
    }

    /// 직계 자식의 gitlink를 순회하며 필요하면 체크아웃 계획을 누적한다.
    fn visit(
        &self,
        links: &Links,
        alignment: bool,
        plan: &mut Vec<Checkout>,
    ) -> Result<(), String> {
        let children: Vec<_> = self
            .repo
            .modules
            .iter()
            .filter(|m| parent(self.repo, &m.path) == self.prefix)
            .collect();
        if links.len() != children.len() {
            return Err("submodule paths added or removed; review topology manually".into());
        }
        for module in children {
            let rel = module
                .path
                .strip_prefix(self.prefix)
                .map_err(|_| "invalid registered submodule path")?;
            let expected = links
                .get(rel)
                .ok_or("submodule path changed; review topology manually")?;
            at(
                &module.path,
                self.visit_child(module, expected, alignment, plan),
            )?;
        }
        Ok(())
    }

    /// 자식의 원격 도달 가능성과 하위 트리를 확인하고 정렬 계획을 만든다.
    fn visit_child(
        &self,
        module: &Module,
        expected: &str,
        alignment: bool,
        plan: &mut Vec<Checkout>,
    ) -> Result<(), String> {
        let child = Scope {
            store: self.store,
            repo: self.repo,
            prefix: &module.path,
        };
        let root = child.root();
        let (branch, _) = git::run(
            &root,
            "submodule branch",
            &["symbolic-ref", "--quiet", "HEAD"],
        )?;
        let published = if let Some(target) = &module.target {
            if !branch.success() || git::inspect(&root)? != *target {
                return Err("registered child target changed".into());
            }
            git::fetch_target(self.store, &root, target)?
        } else {
            if branch.code() != Some(1) || git::pin_endpoints(&root, "origin")? != module.endpoint {
                return Err("registered detached child target changed".into());
            }
            git::fetch(self.store, &root, "origin", "HEAD")?
        };
        if !git::ancestor(&root, expected, &published).unwrap_or(false) {
            return Err(
                "gitlink commit is not reachable from the registered child remote branch".into(),
            );
        }
        child.check_schema(&schema(&root, expected)?)?;
        child.visit(&submodules::tree_links(&root, expected)?, alignment, plan)?;
        if !alignment {
            return Ok(());
        }
        let before = git::head(&root)?;
        if before == expected {
            return Ok(());
        }
        if module.target.is_some() {
            return Err(
                "gitlink differs from the attached child HEAD; reconcile the two branches manually"
                    .into(),
            );
        }
        detached_clean(&root)?;
        if !git::ancestor(&root, &before, expected)? {
            return Err("detached gitlink would move backwards or diverge; review manually".into());
        }
        plan.push(Checkout {
            path: root,
            before,
            after: expected.into(),
        });
        Ok(())
    }

    /// 수신 커밋의 선언과 서브모듈 트리를 검증한다.
    ///
    /// # Errors
    /// 선언, 토폴로지 또는 자식 원격 검증에 실패하면 오류를 반환한다.
    pub(crate) fn check_incoming(&self, commit: &str) -> Result<(), String> {
        let root = self.root();
        self.check_schema(&schema(&root, commit)?)?;
        self.visit(
            &submodules::tree_links(&root, commit)?,
            false,
            &mut Vec::new(),
        )
    }

    /// 인덱스 스냅샷이 분리된 자식의 체크아웃 변경을 요구하지 않는지 확인한다.
    ///
    /// # Errors
    /// 인덱스 검증에 실패하거나 자식 체크아웃 변경이 필요하면 오류를 반환한다.
    pub(crate) fn check_snapshot(&self) -> Result<(), String> {
        let root = self.root();
        self.check_schema(&index_schema(&root)?)?;
        let mut plan = Vec::new();
        self.visit(&submodules::index_links(&root)?, true, &mut plan)?;
        if !plan.is_empty() {
            return Err("snapshot would change a detached submodule gitlink".into());
        }
        Ok(())
    }

    /// 커밋의 gitlink에 맞출 분리된 자식 체크아웃을 계획한다.
    ///
    /// # Errors
    /// 커밋 또는 자식 트리 검증에 실패하면 오류를 반환한다.
    pub(crate) fn plan_commit(&self, commit: &str) -> Result<Vec<Checkout>, String> {
        let root = self.root();
        self.check_schema(&schema(&root, commit)?)?;
        let mut plan = Vec::new();
        self.visit(&submodules::tree_links(&root, commit)?, true, &mut plan)?;
        Ok(plan)
    }

    /// 병합 인덱스의 gitlink에 맞출 자식 체크아웃을 계획한다.
    ///
    /// # Errors
    /// 인덱스 또는 자식 트리 검증에 실패하면 오류를 반환한다.
    pub(crate) fn plan_merge(&self) -> Result<Vec<Checkout>, String> {
        let root = self.root();
        self.check_schema(&index_schema(&root)?)?;
        let mut plan = Vec::new();
        self.visit(&submodules::index_links(&root)?, true, &mut plan)?;
        Ok(plan)
    }

    /// 발행할 이력의 서브모듈 선언과 gitlink 도달 가능성을 검증한다.
    ///
    /// # Errors
    /// 이력이 제한을 넘거나 검증 또는 체크아웃 정렬에 실패하면 오류를 반환한다.
    pub(crate) fn verify_outgoing(&self, commit: &str, upstream: &str) -> Result<(), String> {
        let root = self.root();
        if self
            .repo
            .modules
            .iter()
            .any(|m| parent(self.repo, &m.path) == self.prefix)
        {
            let range = format!("{upstream}..{commit}");
            let max_count = format!("--max-count={}", MAX_UNPUBLISHED_COMMITS + 1);
            let list = git::git(
                &root,
                "submodule outgoing history",
                &["rev-list", &max_count, &range, "--"],
            )?;
            let revisions: Vec<_> = std::str::from_utf8(&list)
                .map_err(|_| "invalid outgoing revision list")?
                .lines()
                .collect();
            if revisions.len() > MAX_UNPUBLISHED_COMMITS {
                return Err(format!(
                    "submodule outgoing history exceeds {MAX_UNPUBLISHED_COMMITS} commits; review and publish manually"
                ));
            }
            let mut checked = BTreeSet::from([submodules::tree_links(&root, commit)?]);
            for revision in revisions.into_iter().filter(|r| *r != commit) {
                self.check_schema(&schema(&root, revision)?)?;
                let links = submodules::tree_links(&root, revision)?;
                if checked.insert(links.clone()) {
                    self.visit(&links, false, &mut Vec::new())?;
                }
            }
        }
        if self.plan_commit(commit)?.is_empty() {
            Ok(())
        } else {
            Err("unable to publish: detached submodule checkout differs from the gitlink".into())
        }
    }

    /// 계획 이후 HEAD가 바뀌지 않았는지 확인하고 분리된 자식을 체크아웃한다.
    ///
    /// # Errors
    /// 자식 상태가 변경되었거나 Git 체크아웃에 실패하면 오류를 반환한다.
    pub(crate) fn apply(&self, plan: Vec<Checkout>) -> Result<(), String> {
        for checkout in &plan {
            detached_clean(&checkout.path)?;
            if git::head(&checkout.path)? != checkout.before {
                return Err("submodule HEAD changed after planning checkout".into());
            }
        }
        for checkout in plan {
            let (status, _) = git::run(
                &checkout.path,
                "submodule checkout branch",
                &["symbolic-ref", "--quiet", "HEAD"],
            )?;
            if status.code() != Some(1) || git::head(&checkout.path)? != checkout.before {
                return Err("submodule branch or HEAD changed before checkout".into());
            }
            git::git(
                &checkout.path,
                "submodule detached checkout",
                &[
                    "checkout",
                    "--detach",
                    "--no-recurse-submodules",
                    "--no-overwrite-ignore",
                    &checkout.after,
                ],
            )?;
        }
        Ok(())
    }
}
