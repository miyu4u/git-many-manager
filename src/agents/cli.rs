use std::borrow::Cow;
use std::fmt;
use std::io::{self, ErrorKind};
use std::os::unix::process::CommandExt;
use std::path::{self, Path};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{
    CONFLICT_PROMPT, DISCORD_WEBHOOK_ENV, HERMES_MAX_TURNS, PROCESS_POLL_INTERVAL,
};

/// `cwd`에서 에이전트를 실행하며 기본 실행 파일 이름은 PATH에서 찾는다.
/// 시간 초과 시 프로세스 그룹을 종료한다. 성공은 충돌 해결 여부가 아닌 정상 종료를 뜻한다.
///
/// # Errors
/// 지원하지 않는 종류, 경로 또는 실행 오류, 비정상 종료 및 시간 초과 시 진단을 반환한다.
pub fn resolve(
    kind: &str,
    executable: &Path,
    cwd: &Path,
    timeout: Duration,
    webhook_env: Option<&str>,
) -> Result<(), String> {
    run(
        kind,
        executable,
        cwd,
        CONFLICT_PROMPT,
        timeout,
        webhook_env,
        false,
    )
}

/// 지정한 프롬프트로 에이전트를 실행하고 제한 시간 안의 종료 결과를 반환한다.
pub(super) fn run(
    kind: &str,
    executable: &Path,
    cwd: &Path,
    prompt: &str,
    timeout: Duration,
    webhook_env: Option<&str>,
    search_bare_name: bool,
) -> Result<(), String> {
    crate::runtime::shutdown::check()?;
    let mut command = agent_command(kind, executable, cwd, prompt, webhook_env, search_bare_name)?;
    let mut child = command
        .spawn()
        .map_err(|error| format!("{kind}: could not start: {error}"))?;
    wait_for_exit(kind, &mut child, timeout)
}

/// 종류별 인자와 격리된 환경을 적용한 자식 프로세스 명령을 구성한다.
/// 지원하지 않는 종류나 절대 경로 변환 실패 시 오류를 반환한다.
fn agent_command(
    kind: &str,
    executable: &Path,
    cwd: &Path,
    prompt: &str,
    webhook_env: Option<&str>,
    search_bare_name: bool,
) -> Result<Command, String> {
    let is_hermes = match kind {
        "hermes" => true,
        "omp" => false,
        _ => return Err(format!("unsupported agent kind: {kind:?}")),
    };
    let executable = if executable.as_os_str() == kind
        || (search_bare_name
            && executable.components().count() == 1
            && matches!(
                executable.components().next(),
                Some(path::Component::Normal(_))
            )) {
        Cow::Borrowed(executable)
    } else {
        absolute_path(executable)
            .map_err(|error| format!("{kind}: invalid executable path: {error}"))?
    };
    let cwd = absolute_path(cwd)
        .map_err(|error| format!("{kind}: invalid working directory path: {error}"))?;

    let mut command = Command::new(executable.as_os_str());
    if is_hermes {
        command
            .args(["chat", "--oneshot", "--quiet", "--cli", "--in"])
            .arg(cwd.as_os_str())
            .args([
                "--ignore-rules",
                "-t",
                "file",
                "--max-turns",
                HERMES_MAX_TURNS,
                "-q",
                prompt,
            ])
            .env_remove("HERMES_YOLO_MODE")
            .env_remove("HERMES_ACCEPT_HOOKS");
    } else {
        command.args([
            "--print",
            "--no-session",
            "--no-context-files",
            "--no-tools",
            "--tools=read,edit,write",
            prompt,
        ]);
    }
    command
        .env_remove(DISCORD_WEBHOOK_ENV)
        .current_dir(&*cwd)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(name) = webhook_env {
        command.env_remove(name);
    }
    Ok(command)
}

/// 절대 경로는 빌리고 상대 경로는 현재 디렉터리 기준으로 변환한다.
fn absolute_path(path: &Path) -> io::Result<Cow<'_, Path>> {
    if path.is_absolute() {
        Ok(Cow::Borrowed(path))
    } else {
        path::absolute(path).map(Cow::Owned)
    }
}

/// 자식 종료를 감시하고 시간 초과나 조회 오류 시 프로세스를 종료한다.
fn wait_for_exit(kind: &str, child: &mut Child, timeout: Duration) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if let Err(reason) = crate::runtime::shutdown::check() {
            return Err(terminate(child, format_args!("{kind}: {reason}")));
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{kind} exited unsuccessfully: {status}")),
            Ok(None) => {}
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => {
                return Err(terminate(
                    child,
                    format_args!("{kind}: could not poll child: {error}"),
                ));
            }
        }

        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(terminate(
                child,
                format_args!("{kind} timed out after {timeout:?}"),
            ));
        }
        thread::sleep(remaining.min(PROCESS_POLL_INTERVAL));
    }
}

/// 자식 프로세스 그룹을 강제 종료하고 회수 결과를 원래 오류에 덧붙인다.
fn terminate(child: &mut Child, reason: fmt::Arguments<'_>) -> String {
    // 회수 전 자식 PID는 agent_command가 생성한 프로세스 그룹을 식별한다.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    let cleanup = match child.kill() {
        Ok(()) => child.wait().map(|_| ()),
        // 조회와 종료 사이에 자식이 끝날 수 있으므로 종료 실패 시 무한 대기하지 않는다.
        Err(_) if matches!(child.try_wait(), Ok(Some(_))) => Ok(()),
        Err(error) => Err(error),
    };
    match cleanup {
        Ok(()) => reason.to_string(),
        Err(error) => format!("{reason}; could not terminate and reap child: {error}"),
    }
}

#[cfg(test)]
#[path = "cli.spec.rs"]
mod tests;
