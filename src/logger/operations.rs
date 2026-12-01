use chrono::Local;
use serde::Serialize;
use std::{
    ffi::OsString,
    fmt::Arguments,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use super::{ConsoleLogger, Logger};
use crate::config::{
    LOCK_FILE_SUFFIX, LOG_TIMESTAMP_FORMAT, LogConfig, MAX_LOG_KEEP_FILES, PRIVATE_DIR_MODE,
    PRIVATE_FILE_MODE,
};

#[derive(Clone)]
pub(crate) struct OperationLogger {
    path: PathBuf,
    max_bytes: u64,
    keep_files: u8,
}

#[derive(Serialize)]
struct Record<'a> {
    timestamp: String,
    level: &'static str,
    message: &'a str,
}

impl OperationLogger {
    /// 해석된 운영 설정으로 CLI와 데몬이 함께 쓰는 로그를 구성한다.
    pub(crate) fn new(config: LogConfig) -> Self {
        Self {
            path: config.path,
            max_bytes: config.max_bytes,
            keep_files: config.keep_files,
        }
    }

    /// 현재 로컬 시각과 수준을 담은 레코드를 남기고, 파일 기록 실패는 표준 오류에 보고한다.
    fn record(&self, level: &'static str, message: &str) {
        let record = Record {
            timestamp: Local::now().format(LOG_TIMESTAMP_FORMAT).to_string(),
            level,
            message,
        };
        if let Err(err) = self.append(&record) {
            ConsoleLogger.error(format_args!("operation log: {err}"));
        }
    }

    /// 로그 경로의 잠금을 획득한 뒤 필요하면 롤링하고 레코드 한 줄을 추가한다.
    fn append(&self, record: &Record<'_>) -> io::Result<()> {
        let mut line = serde_json::to_vec(record)?;
        line.push(b'\n');
        DirBuilder::new()
            .recursive(true)
            .mode(PRIVATE_DIR_MODE)
            .create(self.path.parent().expect("absolute log file path"))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(PRIVATE_FILE_MODE)
            .open(suffixed(&self.path, LOCK_FILE_SUFFIX))?;
        lock.lock()?;
        let size = match fs::metadata(&self.path) {
            Ok(metadata) => metadata.len(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => 0,
            Err(err) => return Err(err),
        };
        if size > 0 && size.saturating_add(line.len() as u64) > self.max_bytes {
            self.roll()?;
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(PRIVATE_FILE_MODE)
            .open(&self.path)?
            .write_all(&line)
    }

    /// 보관 한도를 넘긴 파일을 지우고 최신 보관본이 `.1`이 되도록 로그 이름을 옮긴다.
    /// 보관 개수가 0이면 현재 로그를 제거한다. 호출자는 롤링 잠금을 보유해야 한다.
    fn roll(&self) -> io::Result<()> {
        // A lower retention setting also expires archives from the previous setting.
        let name = self.path.file_name().expect("validated log file name");
        for entry in fs::read_dir(self.path.parent().expect("absolute log file path"))? {
            let entry = entry?;
            let filename = entry.file_name();
            let bytes = filename.as_encoded_bytes();
            let Some(suffix) = bytes
                .strip_prefix(name.as_encoded_bytes())
                .and_then(|s| s.strip_prefix(b"."))
            else {
                continue;
            };
            if std::str::from_utf8(suffix)
                .ok()
                .and_then(|value| value.parse::<u8>().ok())
                .is_some_and(|n| {
                    n > self.keep_files
                        && n <= MAX_LOG_KEEP_FILES
                        && n.to_string().as_bytes() == suffix
                })
            {
                fs::remove_file(entry.path())?;
            }
        }
        if self.keep_files == 0 {
            return fs::remove_file(&self.path);
        }
        for n in (1..self.keep_files).rev() {
            let from = suffixed(&self.path, &format!(".{n}"));
            let to = suffixed(&self.path, &format!(".{}", n + 1));
            match fs::rename(from, to) {
                Ok(()) => (),
                Err(err) if err.kind() == io::ErrorKind::NotFound => (),
                Err(err) => return Err(err),
            }
        }
        fs::rename(&self.path, suffixed(&self.path, ".1"))
    }
}

impl Logger for OperationLogger {
    /// 정상 작업 메시지를 `info` 레코드로 작업 로그에 기록한다.
    fn info(&self, message: Arguments<'_>) {
        self.record("info", &message.to_string());
    }

    /// 오류를 표준 오류에 표시하고 작업 로그에 `error` 레코드로 남긴다.
    fn error(&self, message: Arguments<'_>) {
        let message = message.to_string();
        ConsoleLogger.error(format_args!("{message}"));
        self.record("error", &message);
    }

    /// CLI 결과를 작업 로그에 섞지 않고 타임스탬프 없이 표준 출력으로 보낸다.
    fn output(&self, message: Arguments<'_>) {
        ConsoleLogger.output(message);
    }
}

/// 원래 경로의 확장자를 유지하면서 파일명 끝에 백업 또는 잠금 접미사를 붙인다.
fn suffixed(path: &Path, suffix: &str) -> OsString {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name
}
