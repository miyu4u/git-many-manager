use crate::{
    config::{MAX_SUBMODULE_DEPTH, MAX_SUBMODULES},
    git::{Target, git, head, inspect, line, pin_endpoints, run},
};
use std::{
    collections::{BTreeMap, HashSet, btree_map::Entry},
    fs::{self, Metadata},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Module {
    pub path: PathBuf,
    pub target: Option<Target>,
    pub endpoint: String,
}

/// 초기화된 서브모듈을 재귀적으로 탐색해 자식 우선 순서로 반환한다.
///
/// # Errors
/// 경로, Git 상태 또는 토폴로지가 안전하지 않거나 탐색 제한을 넘으면 오류를 반환한다.
pub fn discover(root: &Path) -> Result<Vec<Module>, String> {
    let root = root
        .canonicalize()
        .map_err(|err| format!("submodules: cannot resolve {root:?}: {err}"))?;
    let mut inventory = Inventory {
        remaining: MAX_SUBMODULES,
        ..Inventory::default()
    };
    inventory.walk(&root, &root, PathBuf::new(), 0)?;
    Ok(inventory.modules)
}

/// 인덱스의 gitlink 경로와 커밋 ID를 수집한다.
///
/// # Errors
/// Git 조회에 실패하거나 gitlink 항목이 유효하지 않으면 오류를 반환한다.
pub fn index_links(root: &Path) -> Result<BTreeMap<PathBuf, String>, String> {
    let output = git(
        root,
        "submodule index",
        &["ls-files", "--stage", "-z", "--"],
    )?;
    parse_links(&output, Listing::Index)
}

/// 지정한 커밋 트리의 gitlink 경로와 커밋 ID를 수집한다.
///
/// # Errors
/// 리비전 인자가 유효하지 않거나 Git 조회 또는 항목 검증에 실패하면 오류를 반환한다.
pub fn tree_links(root: &Path, commit: &str) -> Result<BTreeMap<PathBuf, String>, String> {
    if commit.is_empty() || commit.starts_with('-') || commit.contains('\0') {
        return Err("submodule tree: invalid revision argument".into());
    }
    let output = git(
        root,
        "submodule tree",
        &["ls-tree", "-rz", "--full-tree", commit, "--"],
    )?;
    parse_links(&output, Listing::Tree)
}

#[derive(Clone, Copy)]
enum Listing {
    Index,
    Tree,
}

/// Git의 NUL 구분 목록에서 안전하고 중복되지 않은 gitlink를 파싱한다.
fn parse_links(output: &[u8], listing: Listing) -> Result<BTreeMap<PathBuf, String>, String> {
    let phase = match listing {
        Listing::Index => "submodule index",
        Listing::Tree => "submodule tree",
    };
    let mut links = BTreeMap::new();
    if output.is_empty() {
        return Ok(links);
    }
    let records = output
        .strip_suffix(b"\0")
        .ok_or_else(|| format!("{phase}: missing NUL record terminator"))?;
    for record in records.split(|&byte| byte == 0) {
        let mut fields = record.splitn(2, |&byte| byte == b'\t');
        let header = fields.next().unwrap_or_default();
        let raw_path = fields
            .next()
            .ok_or_else(|| format!("{phase}: malformed record"))?;
        let mut header = header.split(|&byte| byte == b' ');
        if header.next() != Some(b"160000".as_slice()) {
            continue;
        }
        let path = std::str::from_utf8(raw_path)
            .map_err(|_| format!("{phase}: gitlink path must be UTF-8"))?;
        if path.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part.eq_ignore_ascii_case(".git")
                || part.chars().any(char::is_control)
        }) {
            return Err(format!("{phase}: unsafe gitlink path {path:?}"));
        }
        let first = header.next().unwrap_or_default();
        let second = header.next().unwrap_or_default();
        if header.next().is_some() {
            return Err(format!("{phase}: malformed gitlink record at {path:?}"));
        }
        let object = match listing {
            Listing::Index if second == b"0" => first,
            Listing::Index if matches!(second, b"1" | b"2" | b"3") => {
                return Err(format!("{phase}: unmerged gitlink at {path:?}"));
            }
            Listing::Tree if first == b"commit" => second,
            _ => return Err(format!("{phase}: malformed gitlink record at {path:?}")),
        };
        let oid = std::str::from_utf8(object)
            .ok()
            .filter(|oid| {
                matches!(oid.len(), 40 | 64)
                    && oid
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            })
            .ok_or_else(|| format!("{phase}: invalid gitlink object ID at {path:?}"))?;
        match links.entry(PathBuf::from(path)) {
            Entry::Vacant(entry) => {
                entry.insert(oid.to_owned());
            }
            Entry::Occupied(_) => return Err(format!("{phase}: duplicate gitlink at {path:?}")),
        }
    }
    for path in links.keys() {
        if let Some(parent) = path
            .ancestors()
            .skip(1)
            .find(|&parent| links.contains_key(parent))
        {
            return Err(format!(
                "{phase}: overlapping gitlinks at {parent:?} and {path:?}"
            ));
        }
    }
    Ok(links)
}

#[derive(Default)]
struct Inventory {
    modules: Vec<Module>,
    worktrees: HashSet<(u64, u64)>,
    git_dirs: HashSet<(u64, u64)>,
    remaining: usize,
}

impl Inventory {
    /// 작업 트리를 깊이 우선 탐색하고 자식부터 목록에 기록한다.
    fn walk(
        &mut self,
        root: &Path,
        cwd: &Path,
        relative: PathBuf,
        depth: usize,
    ) -> Result<(), String> {
        let links = self
            .links(root, cwd)
            .map_err(|err| format!("submodule inventory at {cwd:?}: {err}"))?;
        if depth == MAX_SUBMODULE_DEPTH && !links.is_empty() {
            return Err(format!(
                "submodules: depth exceeds {MAX_SUBMODULE_DEPTH} at {cwd:?}"
            ));
        }
        self.remaining = self.remaining.checked_sub(links.len()).ok_or_else(|| {
            format!("submodules: module count exceeds {MAX_SUBMODULES} at {cwd:?}")
        })?;
        let attachment = if depth == 0 {
            None
        } else {
            Some(attachment(cwd).map_err(|err| format!("submodule at {cwd:?}: {err}"))?)
        };
        for path in links.into_keys() {
            let child = child_worktree(cwd, &path)?;
            let path = if depth == 0 {
                path
            } else {
                relative.join(path)
            };
            self.walk(root, &child, path, depth + 1)?;
        }
        if let Some((target, endpoint)) = attachment {
            self.modules.push(Module {
                path: relative,
                target,
                endpoint,
            });
        }
        Ok(())
    }

    /// 작업 트리와 Git 디렉터리의 소유 관계 및 인덱스 토폴로지를 검증한다.
    fn links(&mut self, root: &Path, cwd: &Path) -> Result<BTreeMap<PathBuf, String>, String> {
        let dot_git = fs::symlink_metadata(cwd.join(".git"))
            .map_err(|err| format!("missing or inaccessible .git: {err}"))?;
        if !dot_git.is_dir() && !dot_git.is_file() {
            return Err("expected .git to be a regular file or directory".into());
        }
        let top = line(cwd, "submodule worktree", &["rev-parse", "--show-toplevel"])?;
        if canonical_absolute(Path::new(&top))? != cwd {
            return Err("Git top-level does not match the requested worktree".into());
        }
        let worktree = directory_identity(cwd)?;
        if !self.worktrees.insert(worktree) {
            return Err("shared or aliased worktree".into());
        }

        let git_dir = git_directory(cwd, "--git-dir")?;
        let common_dir = git_directory(cwd, "--git-common-dir")?;
        if cwd != root && !git_dir.starts_with(root) {
            return Err("submodule Git directory is outside the registered tree".into());
        }
        let index = index_links(cwd)?;
        if common_dir != git_dir && (cwd != root || !index.is_empty()) {
            return Err("linked worktree with a shared Git common directory".into());
        }
        if !self.git_dirs.insert(directory_identity(&git_dir)?) {
            return Err("shared Git directory".into());
        }

        let commit = head(cwd)?;
        let tree = tree_links(cwd, &commit)?;
        if !index.keys().eq(tree.keys()) {
            return Err("staged submodule additions or removals are not supported".into());
        }
        Ok(index)
    }
}

/// 심볼릭 링크나 별칭을 거치지 않는 자식 작업 트리 경로를 확인한다.
fn child_worktree(cwd: &Path, path: &Path) -> Result<PathBuf, String> {
    let mut child = cwd.to_path_buf();
    for part in path {
        child.push(part);
        let metadata = fs::symlink_metadata(&child)
            .map_err(|err| format!("submodules: cannot inspect {child:?}: {err}"))?;
        if !metadata.is_dir() {
            return Err(format!(
                "submodules: expected a non-symlink directory at {child:?}"
            ));
        }
    }
    if canonical_absolute(&child)? != child {
        return Err(format!(
            "submodules: worktree path resolves to an alias at {child:?}"
        ));
    }
    Ok(child)
}

/// 절대 경로만 받아 정규화된 실제 경로를 반환한다.
fn canonical_absolute(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!(
            "submodules: expected an absolute path, got {path:?}"
        ));
    }
    path.canonicalize()
        .map_err(|err| format!("submodules: cannot resolve {path:?}: {err}"))
}

/// 디렉터리의 장치 번호와 inode를 반환해 별칭 판별에 사용한다.
fn directory_identity(path: &Path) -> Result<(u64, u64), String> {
    let metadata: Metadata =
        fs::metadata(path).map_err(|err| format!("submodules: cannot inspect {path:?}: {err}"))?;
    if !metadata.is_dir() {
        return Err(format!("submodules: expected a directory at {path:?}"));
    }
    Ok((metadata.dev(), metadata.ino()))
}

/// Git이 보고하는 디렉터리를 절대 정규 경로로 조회한다.
fn git_directory(cwd: &Path, option: &str) -> Result<PathBuf, String> {
    let path = line(
        cwd,
        "submodule Git directory",
        &["rev-parse", "--path-format=absolute", option],
    )?;
    canonical_absolute(Path::new(&path))
}

/// 브랜치에 연결된 자식의 대상 또는 분리된 자식의 고정 원격을 조회한다.
fn attachment(cwd: &Path) -> Result<(Option<Target>, String), String> {
    let phase = "submodule HEAD branch";
    let (status, _) = run(cwd, phase, &["symbolic-ref", "-q", "HEAD"])?;
    if status.success() {
        Ok((Some(inspect(cwd)?), String::new()))
    } else if status.code() == Some(1) {
        Ok((None, pin_endpoints(cwd, "origin")?))
    } else {
        Err(format!("{phase}: Git failed ({status})"))
    }
}
