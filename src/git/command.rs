use std::{
    path::Path,
    process::{Command, ExitStatus, Stdio},
};

use crate::{
    config::{DISCORD_WEBHOOK_ENV, GIT_TIMEOUT},
    process,
};

/// 지정한 디렉터리에서 비대화형 Git 명령을 실행하고 종료 상태와 표준 출력을 반환한다.
///
/// # Errors
/// 프로세스를 실행하거나 제한 시간 안에 출력을 수집하지 못하면 단계명이 포함된 오류를 반환한다.
pub(crate) fn run(cwd: &Path, phase: &str, args: &[&str]) -> Result<(ExitStatus, Vec<u8>), String> {
    process::capture(&mut command(cwd, args), GIT_TIMEOUT)
        .map_err(|_| format!("{phase}: could not run Git command (timeout {GIT_TIMEOUT:?})"))
}

/// Git stdout 수집량을 제한한다. 실행 실패와 정리 실패를 분류해 반환한다.
pub(super) fn bounded(cwd: &Path, args: &[&str], limit: usize) -> Result<Vec<u8>, &'static str> {
    let (status, output) = process::capture_bounded(&mut command(cwd, args), GIT_TIMEOUT, limit)?;
    if status.success() {
        Ok(output)
    } else {
        Err("summary")
    }
}

fn command(cwd: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    // The daemon's environment must not redirect Git's repository, index or config.
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_")
            && name != "GIT_CONFIG_GLOBAL"
            && name != "GIT_CONFIG_SYSTEM"
            && name != "GIT_CONFIG_NOSYSTEM"
        {
            cmd.env_remove(name);
        }
    }
    cmd.current_dir(cwd)
        .env_remove(DISCORD_WEBHOOK_ENV)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", ":")
        .env("GIT_ASKPASS", "/usr/bin/false")
        .env("SSH_ASKPASS", "/usr/bin/false")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
        .env("GCM_INTERACTIVE", "Never")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh")
        .args([
            "--literal-pathspecs",
            "-c",
            "rerere.enabled=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "http.followRedirects=false",
            "-c",
            "gc.auto=0",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "rerere.enabled=false",
        ])
        .args(args);
    cmd
}

/// Git 명령이 성공하면 표준 출력을 바이트로 반환한다.
///
/// # Errors
/// 명령 실행에 실패하거나 종료 상태가 성공이 아니면 오류를 반환한다.
pub(crate) fn git(cwd: &Path, phase: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let (status, output) = run(cwd, phase, args)?;
    if status.success() {
        Ok(output)
    } else {
        Err(failed(phase, status))
    }
}

/// Git 종료 코드 0과 1을 각각 참과 거짓으로 해석한다.
///
/// # Errors
/// 명령 실행에 실패하거나 다른 종료 상태를 받으면 오류를 반환한다.
pub(super) fn boolean(cwd: &Path, phase: &str, args: &[&str]) -> Result<bool, String> {
    match run(cwd, phase, args)?.0 {
        status if status.success() => Ok(true),
        status if status.code() == Some(1) => Ok(false),
        status => Err(failed(phase, status)),
    }
}

/// 단계명과 Git 종료 상태로 오류 메시지를 만든다.
pub(super) fn failed(phase: &str, status: ExitStatus) -> String {
    format!("{phase}: Git failed ({status})")
}

/// 지정한 종료 바이트를 제거하고 단일 UTF-8 Git 값을 반환한다.
///
/// # Errors
/// 종료 바이트가 없거나 값이 비어 있거나 NUL 또는 유효하지 않은 UTF-8을 포함하면 오류를 반환한다.
pub(super) fn terminated(output: Vec<u8>, end: u8, phase: &str) -> Result<String, String> {
    let mut output = output;
    if output.pop() != Some(end) || output.is_empty() || output.contains(&0) {
        return Err(format!("{phase}: expected one Git value"));
    }
    String::from_utf8(output).map_err(|_| format!("{phase}: expected UTF-8 Git output"))
}

/// Git 명령의 개행으로 끝나는 단일 출력을 문자열로 반환한다.
///
/// # Errors
/// 명령이 실패하거나 출력이 기대한 형식이 아니면 오류를 반환한다.
pub(crate) fn line(cwd: &Path, phase: &str, args: &[&str]) -> Result<String, String> {
    terminated(git(cwd, phase, args)?, b'\n', phase)
}
