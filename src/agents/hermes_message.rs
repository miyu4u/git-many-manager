use super::MessageConfig;
use serde::Deserialize;
use std::{
    io::{Seek, Write},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

const DRIVER: &str = include_str!("hermes_message.py");
const MAX_INPUT: usize = 8192;
const MAX_OUTPUT: usize = 8192;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    title: String,
    body: String,
}

/// 제한된 요약을 독립 Hermes 텍스트 호출에 전달하고 커밋 메시지 초안을 반환한다.
/// # Errors
/// 환경 설정, 실행, 시간 제한 또는 응답 검사 실패를 고정된 분류로 반환한다.
pub(crate) fn generate(
    config: &MessageConfig,
    root: &Path,
    summary: &str,
) -> Result<String, &'static str> {
    if summary.len() > MAX_INPUT {
        return Err("input_limit");
    }
    let scratch = tempfile::Builder::new()
        .prefix("git-many-manager-message-")
        .tempdir()
        .map_err(|_| "workspace")?;
    if scratch
        .path()
        .canonicalize()
        .ok()
        .is_none_or(|path| path.starts_with(root))
    {
        return Err("workspace");
    }
    let mut input = tempfile::tempfile_in(scratch.path()).map_err(|_| "input")?;
    input
        .write_all(summary.as_bytes())
        .and_then(|()| input.rewind())
        .map_err(|_| "input")?;
    let (model, effort) = config.selection();
    let mut cmd = match config.harness {
        super::message_config::Harness::Hermes => Command::new(&config.python),
    };
    cmd.current_dir(scratch.path())
        .env_clear()
        .env("HOME", scratch.path())
        .env("TMPDIR", scratch.path())
        .env("PATH", "/usr/bin:/bin")
        .env("HERMES_DISABLE_LAZY_INSTALLS", "1")
        .env("HERMES_HOME", &config.hermes_home)
        .stdin(Stdio::from(input))
        .args(["-I", "-B", "-c", DRIVER])
        .arg(&config.hermes_install)
        .args([
            &config.provider,
            model,
            effort.unwrap_or(""),
            &config.timeout_secs.to_string(),
        ]);
    let (status, bytes) = crate::process::capture_bounded(
        &mut cmd,
        Duration::from_secs(config.timeout_secs),
        MAX_OUTPUT,
    )?;
    match status.code() {
        Some(0) => parse(&bytes),
        Some(6) => Err("authentication"),
        Some(7) => Err("format"),
        Some(8) => Err("empty"),
        _ => Err("execution"),
    }
}

fn parse(bytes: &[u8]) -> Result<String, &'static str> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err("empty");
    }
    let Message { title, body } = serde_json::from_slice(bytes).map_err(|_| "format")?;
    if title.is_empty()
        || title.len() > 200
        || title.trim() != title
        || title.chars().any(char::is_control)
        || body.trim().is_empty()
        || body.len() > 4096
        || body.trim() != body
        || body.chars().any(|c| c.is_control() && c != '\n')
        || std::iter::once(title.as_str())
            .chain(body.lines())
            .any(|line| {
                [
                    "sync-time:",
                    "sync-trigger:",
                    "sync-policy:",
                    "recovery-token:",
                    "sync-schedule:",
                    "sync-registration:",
                    "sync-interval:",
                    "sync-startup:",
                    "sync-retry:",
                    "initial-spread-max-seconds:",
                    "jitter-max-seconds:",
                    "consecutive-failures:",
                    "backoff-initial-seconds:",
                    "backoff-max-seconds:",
                    "interval-seconds:",
                    "conflict-auto-push:",
                ]
                .iter()
                .any(|key| line.trim_start().to_ascii_lowercase().starts_with(key))
            })
    {
        return Err("format");
    }
    Ok(format!("{title}\n\n{body}"))
}

#[cfg(test)]
#[path = "hermes_message.spec.rs"]
mod tests;
