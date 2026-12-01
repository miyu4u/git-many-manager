use super::{
    Plan,
    inspect::{self, CONFIG, Local},
};
use crate::git;
use std::path::Path;

/// 각 쓰기 직전 브랜치, 작업 트리와 검토된 커밋을 다시 대조한다.
fn ready(root: &Path, plan: &Plan, attached: bool) -> Result<Local, String> {
    git::idle(root)?;
    inspect::available(root, attached)?;
    let work = inspect::work(root)?;
    if !work.is_empty() {
        return Err(format!(
            "worktree changed; preserve local work and inspect manually:\n{work}"
        ));
    }
    let now = Local::read(root)?;
    if !now.matches_transition(&plan.start, &plan.result, attached) {
        return Err(
            "HEAD, local main or upstream changed; preserve local history and preview again".into(),
        );
    }
    Ok(now)
}

/// 기존 main으로 잠시 이동해도 검토한 detached 커밋이 GC되지 않게 직접 참조를 고정한다.
fn protect(root: &Path, guard: &str, plan: &Plan) -> Result<(), String> {
    match inspect::direct_ref(root, guard)? {
        Some(id) if id == plan.start.head => Ok(()),
        Some(_) => Err("recovery safety ref differs from the reviewed detached HEAD; preserve it and inspect manually".into()),
        None => {
            git::git(root, "protect detached history", &[
                "update-ref", "--no-deref", guard, &plan.start.head, &"0".repeat(plan.start.head.len()),
            ])?;
            Ok(())
        }
    }
}

/// Git이 실제로 떠난 detached tip을 검사한다. switch에는 이전 OID를 지정할 수 없으므로
/// 사전 검사 이후 만들어진 커밋은 별도 ref에 보존하고 보류를 유지한다. 중단 후에도 같은 증거를 사용한다.
fn verify_switched_source(root: &Path, expected: &str) -> Result<(), String> {
    let record = git::line(
        root,
        "actual checkout source; inspect HEAD reflog",
        &[
            "reflog",
            "show",
            "-1",
            "--grep-reflog=^checkout: moving from ",
            "--format=%gs",
            "HEAD",
        ],
    )?;
    let actual = record
        .strip_prefix("checkout: moving from ")
        .and_then(|s| s.strip_suffix(" to main"))
        .filter(|s| git::oid(s))
        .ok_or(
            "cannot verify the detached checkout source; preserve HEAD reflog and review manually",
        )?;
    if actual != expected {
        let reference = format!("refs/git-many-manager/preserved/{actual}");
        match inspect::direct_ref(root, &reference)? {
            Some(oid) if oid == actual => (),
            None => {
                git::git(
                    root,
                    "preserve changed checkout source",
                    &[
                        "update-ref",
                        "--no-deref",
                        &reference,
                        actual,
                        &"0".repeat(actual.len()),
                    ],
                )?;
            }
            Some(_) => {
                return Err(format!(
                    "{reference} already exists; preserve detached tip {actual} manually"
                ));
            }
        }
        return Err(format!(
            "checkout source changed: expected {expected}; local commit {actual} preserved at {reference}. Restore the reviewed detached HEAD, finish this recovery, then integrate the preserved commit before sync"
        ));
    }
    Ok(())
}

/// 새 main은 강제 없이 만들고, 기존 main은 해당 작업 트리에서만 빨리 감는다.
/// 작업 트리 점유, 무시된 파일 및 비 fast-forward에 대한 Git 자체의 거부를 유지한다.
pub(super) fn apply(root: &Path, guard: &str, plan: &Plan, attached: bool) -> Result<(), String> {
    let now = ready(root, plan, attached)?;
    if !attached {
        if now.main.is_some() && now.main.as_deref() != Some(&plan.result) {
            protect(root, guard, plan)?;
        }
        for (key, value) in CONFIG {
            if !inspect::configured(root, key, value)? {
                git::git(
                    root,
                    "configure missing upstream",
                    &["config", "--local", "--add", key, value],
                )?;
            }
        }
        let now = ready(root, plan, false)?;
        let mut args = vec![
            "-c",
            "core.logAllRefUpdates=always",
            "switch",
            "--no-guess",
            "--no-recurse-submodules",
            "--no-overwrite-ignore",
        ];
        if now.main.is_none() {
            args.extend(["--no-track", "-c", "main", &plan.result]);
        } else {
            args.push("main");
        }
        git::git(
            root,
            "safe main checkout (inspect ignored files and other worktrees on refusal)",
            &args,
        )?;
    }
    verify_switched_source(root, &plan.start.head)?;
    if ready(root, plan, true)?.head != plan.result {
        if inspect::direct_ref(root, guard)?.as_deref() != Some(&plan.start.head) {
            return Err("missing intermediate checkout proof; do not advance main".into());
        }
        git::git(
            root,
            "fast-forward reviewed main (inspect ignored files on refusal)",
            &[
                "-c",
                "branch.main.mergeOptions=",
                "merge",
                "--ff-only",
                "--no-autostash",
                "--no-squash",
                "--no-overwrite-ignore",
                &plan.result,
            ],
        )?;
    }
    if ready(root, plan, true)?.head != plan.result {
        return Err(
            "main did not reach the reviewed commit; preserve the safety ref and inspect manually"
                .into(),
        );
    }
    Ok(())
}

/// 최종 main을 확인한 뒤 자신이 만든 커밋 보호 참조만 CAS로 해제한다.
pub(super) fn release(root: &Path, guard: &str, plan: &Plan) -> Result<(), String> {
    if let Some(id) = inspect::direct_ref(root, guard)? {
        if id != plan.start.head {
            return Err("recovery safety ref changed; leave it intact and inspect manually".into());
        }
        git::git(
            root,
            "release protected detached history",
            &["update-ref", "--no-deref", "-d", guard, &id],
        )?;
    }
    Ok(())
}
