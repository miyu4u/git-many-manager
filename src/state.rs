use crate::{
    Hold, Repo,
    config::{
        Config, DEFAULT_STATE_DIR, FetchPolicy, LOCK_FILE_SUFFIX, PRIVATE_DIR_MODE,
        PRIVATE_FILE_MODE, REGISTRY_FILE, SYNC_INTERVAL_SECS, SchedulerConfig,
    },
    logger::OperationLogger,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[cfg(all(feature = "test-fault-injection", not(debug_assertions)))]
compile_error!("test-fault-injection must not be enabled in release builds");

#[cfg(feature = "test-fault-injection")]
fn fault(entry: &Entry, point: &str) -> Result<(), String> {
    if let Some(path) = std::env::var_os("GMM_TEST_STATE_IO_TRACE") {
        let event = match point {
            "before" => "file-sync",
            "after" => "replace",
            "saved" => "directory-sync",
            _ => unreachable!(),
        };
        let mut trace = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(io_error)?;
        writeln!(trace, "{event}").map_err(io_error)?;
    }
    let phase = match &entry.hold {
        Some(Hold::Pending { .. }) => "pending",
        Some(Hold::Publishing { .. }) => "publishing",
        Some(Hold::Active { operation }) => match operation.stage {
            crate::recovery::Stage::Snapshot if operation.snapshot.is_some() => "snapshot_prepared",
            crate::recovery::Stage::Snapshot => "snapshot",
            crate::recovery::Stage::Merge => "merge",
            crate::recovery::Stage::CleanMerge(_) => "clean_merge",
            crate::recovery::Stage::Conflict | crate::recovery::Stage::ConflictMessage(_) => {
                "conflict"
            }
            crate::recovery::Stage::FastForward => "fast_forward",
            crate::recovery::Stage::Reconcile | crate::recovery::Stage::ReconcileMessage(_) => {
                "reconcile"
            }
        },
        None => "clear",
        _ => return Ok(()),
    };
    let value = std::env::var("GMM_TEST_STATE_FAULT").unwrap_or_default();
    if value == format!("{phase}:{point}:error") {
        return Err(format!("injected state failure at {phase}:{point}"));
    }
    if value == format!("{phase}:{point}:kill") {
        // SAFETY: raising SIGKILL targets this process only.
        unsafe { libc::raise(libc::SIGKILL) };
        unreachable!();
    }
    Ok(())
}

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    logger: OperationLogger,
    scheduler: SchedulerConfig,
    commit_message: Option<crate::agents::MessageConfig>,
    fetch: FetchPolicy,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Registry {
    pub next_id: u64,
    pub repos: Vec<Repo>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Entry {
    #[serde(deserialize_with = "deserialize_hold")]
    pub hold: Option<Hold>,
    pub last: Option<String>,
    #[serde(default)]
    pub pending_event: Option<String>,
}

fn deserialize_hold<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Hold>, D::Error> {
    Option::<Hold>::deserialize(deserializer)
}

impl Store {
    /// 지정된 `root` 또는 기본 홈 경로에 상태 디렉터리를 마련하고 운영 설정을 읽는다.
    ///
    /// # Errors
    /// 기본 경로를 정할 수 없거나, 디렉터리가 실행 계정 소유가 아니거나
    /// 다른 계정에 쓰기를 허용하거나, 설정을 읽고 검증하지 못하면 오류를 반환한다.
    pub fn open(root: Option<PathBuf>) -> Result<Self, String> {
        let root = match root {
            Some(root) => root,
            None => PathBuf::from(
                std::env::var_os("HOME")
                    .filter(|p| !p.is_empty())
                    .ok_or("set HOME or use --state-dir")?,
            )
            .join(DEFAULT_STATE_DIR),
        };
        DirBuilder::new()
            .recursive(true)
            .mode(PRIVATE_DIR_MODE)
            .create(&root)
            .map_err(io_error)?;
        let root = fs::canonicalize(root).map_err(io_error)?;
        let metadata = fs::metadata(&root).map_err(io_error)?;
        // SAFETY: geteuid has no arguments or caller preconditions.
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
            return Err(
                "state directory must be owned by the current user and not writable by group or others"
                    .into(),
            );
        }
        let config = Config::load(&root)?;
        Ok(Self {
            root,
            logger: OperationLogger::new(config.log),
            scheduler: config.scheduler,
            commit_message: config.commit_message,
            fetch: config.fetch,
        })
    }

    /// 실제 파일 위치의 기준이 되는 정규화된 상태 디렉터리 경로를 반환한다.
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// 현재 Store가 읽은 메시지 생성 설정을 반환한다.
    pub(crate) fn commit_message(&self) -> Option<&crate::agents::MessageConfig> {
        self.commit_message.as_ref()
    }

    /// 현재 상태 디렉터리의 설정을 적용한 작업 로거를 반환한다.
    pub(crate) fn logger(&self) -> &OperationLogger {
        &self.logger
    }

    /// 프로세스를 시작할 때 읽은 예약 실행 설정을 반환한다.
    pub(crate) fn scheduler_config(&self) -> SchedulerConfig {
        self.scheduler
    }

    /// 같은 상태 디렉터리의 네트워크 fetch에 적용하는 제한 정책을 반환한다.
    pub(crate) fn fetch_policy(&self) -> &FetchPolicy {
        &self.fetch
    }
    /// 저장된 등록 목록을 읽는다. 등록 파일이 없으면 빈 목록으로 시작한다.
    ///
    /// # Errors
    /// 파일 읽기나 JSON 해석에 실패하거나 등록된 간격이 허용 범위를 벗어나면 오류를 반환한다.
    pub fn registry(&self) -> Result<Registry, String> {
        let registry: Registry = self.read(REGISTRY_FILE)?;
        if registry
            .repos
            .iter()
            .any(|r| !SYNC_INTERVAL_SECS.contains(&r.interval))
        {
            return Err(format!(
                "invalid {REGISTRY_FILE}: interval must be {}–{} seconds",
                SYNC_INTERVAL_SECS.start(),
                SYNC_INTERVAL_SECS.end()
            ));
        }
        Ok(registry)
    }
    /// `registry`로 등록 파일을 원자적으로 교체한다. 동시 수정을 막으려면 호출자가 레지스트리 잠금을 보유해야 한다.
    ///
    /// # Errors
    /// JSON 직렬화, 파일 교체 또는 디스크 동기화에 실패하면 오류를 반환한다.
    pub fn save_registry(&self, registry: &Registry) -> Result<(), String> {
        self.write(REGISTRY_FILE, registry)
    }
    /// 등록 ID에 해당하는 복구 상태를 읽으며, 파일이 없으면 기본 상태를 반환한다.
    ///
    /// # Errors
    /// 파일 읽기나 JSON 해석에 실패하면 오류를 반환한다.
    pub fn entry(&self, id: u64) -> Result<Entry, String> {
        self.read(&format!("repo-{id}.json"))
    }
    /// 등록 ID의 복구 상태 파일을 `entry`로 원자적으로 교체한다.
    ///
    /// # Errors
    /// JSON 직렬화, 파일 교체 또는 디스크 동기화에 실패하면 오류를 반환한다.
    pub fn save_entry(&self, id: u64, entry: &Entry) -> Result<(), String> {
        #[cfg(feature = "test-fault-injection")]
        {
            self.write_with(&format!("repo-{id}.json"), entry, |after| {
                fault(entry, if after { "after" } else { "before" })
            })?;
            fault(entry, "saved")
        }
        #[cfg(not(feature = "test-fault-injection"))]
        self.write(&format!("repo-{id}.json"), entry)
    }
    /// 등록 ID의 잠금을 기다리지 않고 시도한다. 사용 중이면 `None`, 획득하면 잠금 핸들을 반환한다.
    ///
    /// # Errors
    /// 잠금 파일에 접근하거나 잠금을 시도하는 중 경합 이외의 오류가 나면 실패한다.
    pub fn repo_lock(&self, id: u64) -> Result<Option<File>, String> {
        self.lock(&format!("repo-{id}"))
    }

    /// `name`으로 지정한 잠금을 기다리지 않고 시도한다. 돌려준 핸들이 닫힐 때 잠금이 해제된다.
    ///
    /// # Errors
    /// 다른 작업의 잠금 점유는 `None`으로 반환하고, 파일이나 잠금 시스템 호출 오류만 실패로 반환한다.
    pub fn lock(&self, name: &str) -> Result<Option<File>, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(PRIVATE_FILE_MODE)
            .open(self.root.join(format!("{name}{LOCK_FILE_SUFFIX}")))
            .map_err(io_error)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(io_error(error)),
        }
    }

    /// 상태 파일을 지정한 타입으로 해석하며, 파일이 없는 경우에만 해당 타입의 기본값을 반환한다.
    fn read<T: DeserializeOwned + Default>(&self, name: &str) -> Result<T, String> {
        match File::open(self.root.join(name)) {
            Ok(file) => serde_json::from_reader(file).map_err(|e| format!("invalid {name}: {e}")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(io_error(e)),
        }
    }

    /// 같은 디렉터리에 저장한 임시 JSON 파일로 대상 파일을 교체하고 파일과 디렉터리를 디스크에 동기화한다.
    fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<(), String> {
        self.write_with(name, value, |_| Ok(()))
    }

    fn write_with<T: Serialize>(
        &self,
        name: &str,
        value: &T,
        mut checkpoint: impl FnMut(bool) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut tmp = tempfile::NamedTempFile::new_in(&self.root).map_err(io_error)?;
        serde_json::to_writer_pretty(tmp.as_file_mut(), value).map_err(|e| e.to_string())?;
        tmp.write_all(b"\n").map_err(io_error)?;
        tmp.as_file().sync_all().map_err(io_error)?;
        checkpoint(false)?;
        tmp.persist(self.root.join(name))
            .map_err(|e| io_error(e.error))?;
        checkpoint(true)?;
        File::open(&self.root)
            .and_then(|dir| dir.sync_all())
            .map_err(io_error)
    }
}

/// 상태 저장 중 발생한 입출력 오류에 출처를 붙여 진단 문자열로 변환한다.
fn io_error(error: io::Error) -> String {
    format!("state I/O: {error}")
}

#[cfg(test)]
#[path = "state.spec.rs"]
mod tests;
