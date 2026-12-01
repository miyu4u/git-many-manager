use std::path::Path;

use super::super::{
    command::{git, run},
    worktree::{ancestor, oid},
};

#[cfg(test)]
#[path = "tracking.spec.rs"]
mod tests;

#[derive(Debug, PartialEq, Eq)]
struct Mapping {
    destination: String,
    force: bool,
}

/// 전송 전 fetch 매핑과 목적지 OID를 보관하여 단일 tracking ref의 CAS 갱신을 제한한다.
pub(super) struct Tracking {
    remote: String,
    upstream: String,
    specs: Vec<String>,
    mapping: Option<Mapping>,
    previous: Option<String>,
}

fn config(root: &Path, remote: &str) -> Result<Vec<String>, String> {
    let key = format!("remote.{remote}.fetch");
    let (status, output) = run(
        root,
        "tracking refspec",
        &["config", "--null", "--get-all", &key],
    )?;
    if status.code() == Some(1) && output.is_empty() {
        return Ok(Vec::new());
    }
    if !status.success() || !output.ends_with(&[0]) {
        return Err("tracking: could not read fetch refspecs".into());
    }
    let text = std::str::from_utf8(&output[..output.len() - 1])
        .map_err(|_| "tracking: expected UTF-8 fetch refspecs")?;
    Ok(text.split('\0').map(str::to_owned).collect())
}

fn valid_pattern(root: &Path, reference: &str, abbreviated: bool) -> Result<(), String> {
    let expanded = if abbreviated && !reference.starts_with("refs/") {
        format!("refs/heads/{reference}")
    } else {
        reference.to_owned()
    };
    git(
        root,
        "tracking refspec",
        &["check-ref-format", "--refspec-pattern", &expanded],
    )?;
    Ok(())
}

fn capture<'a>(pattern: &str, reference: &'a str) -> Option<&'a str> {
    if let Some((prefix, suffix)) = pattern.split_once('*') {
        reference.strip_prefix(prefix)?.strip_suffix(suffix)
    } else {
        (pattern == reference).then_some("")
    }
}

fn mapping(root: &Path, specs: &[String], upstream: &str) -> Result<Option<Mapping>, String> {
    let mut matches = Vec::new();
    let mut excluded = false;
    for spec in specs {
        if let Some(source) = spec.strip_prefix('^') {
            if source.contains(':') {
                return Err("tracking: invalid negative fetch refspec".into());
            }
            valid_pattern(root, source, true)?;
            excluded |= capture(source, upstream).is_some();
            continue;
        }
        let (force, spec) = spec
            .strip_prefix('+')
            .map_or((false, spec.as_str()), |s| (true, s));
        let (source, destination) = spec.split_once(':').unwrap_or((spec, ""));
        if !source.is_empty() && !oid(source) {
            valid_pattern(root, source, true)?;
        }
        if !destination.is_empty() {
            valid_pattern(root, destination, false)?;
        }
        if source.matches('*').count() != destination.matches('*').count() {
            return Err("tracking: unpaired wildcard fetch refspec".into());
        }
        // Git's tracking lookup matches the full merge ref, without fetch DWIM.
        if let Some(part) = capture(source, upstream)
            && !destination.is_empty()
        {
            matches.push(Mapping {
                destination: destination.replace('*', part),
                force,
            });
        }
    }
    if excluded {
        return Ok(None);
    }
    let Some(mut selected) = matches.pop() else {
        return Ok(None);
    };
    for other in matches {
        if other.destination != selected.destination {
            return Err("tracking: ambiguous fetch destinations for upstream".into());
        }
        // Duplicate mappings cannot weaken a non-force rule.
        selected.force &= other.force;
    }
    if !selected.destination.starts_with("refs/")
        || selected.destination.starts_with("refs/heads/")
        || selected.destination.starts_with("refs/tags/")
    {
        return Err("tracking: destination must not be a local branch or tag".into());
    }
    git(
        root,
        "tracking destination",
        &["check-ref-format", &selected.destination],
    )?;
    Ok(Some(selected))
}

fn previous(root: &Path, destination: &str) -> Result<Option<String>, String> {
    let output = git(
        root,
        "tracking reference",
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(symref)",
            "--",
            destination,
        ],
    )?;
    let text = std::str::from_utf8(&output).map_err(|_| "tracking: invalid reference output")?;
    for entry in text.lines() {
        let mut fields = entry.splitn(3, ' ');
        if fields.next() != Some(destination) {
            continue;
        }
        let value = fields.next().unwrap_or_default();
        if !fields.next().unwrap_or_default().is_empty() {
            return Err("tracking: symbolic destination is not allowed".into());
        }
        if !oid(value) {
            return Err("tracking: invalid destination object ID".into());
        }
        return Ok(Some(value.into()));
    }
    // for-each-ref omits dangling symbolic references.
    if run(
        root,
        "tracking symbolic reference",
        &["symbolic-ref", "--quiet", destination],
    )?
    .0
    .success()
    {
        return Err("tracking: symbolic destination is not allowed".into());
    }
    Ok(None)
}

/// 원격 `upstream`의 fetch 매핑을 검증하고 로컬 tracking ref 이름을 반환한다.
/// 매핑이 없거나 제외된 경우 `None`이며 어떤 참조도 갱신하지 않는다.
///
/// # Errors
/// 매핑이 잘못되거나 모호하거나 기존 목적지 ref가 유효하지 않으면 실패한다.
pub(crate) fn tracking_destination(
    root: &Path,
    remote: &str,
    upstream: &str,
) -> Result<Option<String>, String> {
    Ok(Tracking::prepare(root, remote, upstream)?
        .mapping
        .map(|mapping| mapping.destination))
}

impl Tracking {
    /// `root`의 `remote` fetch 매핑과 `upstream` 목적지 값을 전송 전에 고정한다.
    /// 매핑이 없거나 negative로 제외되면 갱신하지 않는 상태를 반환한다.
    ///
    /// # Errors
    /// 매핑이 잘못되거나 모호하거나 목적지가 로컬 브랜치, 태그 또는 심볼릭 참조면 실패한다.
    pub(super) fn prepare(root: &Path, remote: &str, upstream: &str) -> Result<Self, String> {
        let specs = config(root, remote)?;
        let mapping = mapping(root, &specs, upstream)?;
        let previous = mapping
            .as_ref()
            .map(|m| previous(root, &m.destination))
            .transpose()?
            .flatten();
        Ok(Self {
            remote: remote.into(),
            upstream: upstream.into(),
            specs,
            mapping,
            previous,
        })
    }

    /// `root`에서 관측한 원격 `observed` OID로 단일 tracking ref만 CAS 갱신한다.
    ///
    /// # Errors
    /// 비강제 rewrite, 설정/OID 변경 또는 관측된 심볼릭 목적지는 거부한다.
    /// 마지막 검사 뒤 동일 OID 심볼릭 전환은 Git CAS가 직접 참조로 정규화할 수 있으나
    /// `--no-deref`로 그 참조 대상인 작업 브랜치는 변경하지 않는다.
    pub(super) fn update(self, root: &Path, observed: &str) -> Result<(), String> {
        if config(root, &self.remote)? != self.specs {
            return Err("tracking: fetch refspecs changed during transfer".into());
        }
        let Some(mapping) = self.mapping else {
            return Ok(());
        };
        if !oid(observed) {
            return Err("tracking: invalid observed object ID".into());
        }
        if previous(root, &mapping.destination)? != self.previous {
            return Err("tracking: destination changed during transfer".into());
        }
        if let Some(before) = &self.previous
            && !mapping.force
            && before != observed
            && !ancestor(root, before, observed)?
        {
            return Err(format!(
                "tracking: non-fast-forward update for {} requires '+' fetch refspec",
                self.upstream
            ));
        }
        // Git's OID CAS can normalize a same-OID symbolic ref inserted after
        // the check above. --no-deref still prevents changing its referent.
        let absent = "0".repeat(observed.len());
        git(
            root,
            "tracking: destination CAS update failed",
            &[
                "update-ref",
                "--no-deref",
                "-m",
                "git-many-manager: observed upstream",
                &mapping.destination,
                observed,
                self.previous.as_deref().unwrap_or(&absent),
            ],
        )?;
        Ok(())
    }
}
