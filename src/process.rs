use crate::config::PROCESS_POLL_INTERVAL;
use std::io::{self, Read, Seek};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// `command`를 표준 입력 없이 실행하고 표준 오류는 버린다. 종료 상태와 표준 출력 바이트를 반환한다.
/// 명령이 0이 아닌 상태로 종료한 경우에도 종료 상태는 정상 반환값에 포함된다.
///
/// # Errors
/// 프로세스 실행·대기·출력 읽기가 실패하거나 `timeout`을 넘기면 오류를 반환한다.
pub fn capture(command: &mut Command, timeout: Duration) -> Result<(ExitStatus, Vec<u8>), String> {
    crate::runtime::shutdown::check()?;
    let mut stdout = tempfile::tempfile().map_err(|_| "cannot create subprocess stdout file")?;
    let writer = stdout
        .try_clone()
        .map_err(|_| "cannot duplicate subprocess stdout file")?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::null());
    #[cfg(unix)]
    command.process_group(0);

    let start = Instant::now();
    let mut child = command.spawn().map_err(|_| "cannot start subprocess")?;
    let status = loop {
        if let Err(reason) = crate::runtime::shutdown::check() {
            return Err(stop(&mut child, &reason));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err(stop(&mut child, "cannot wait for subprocess")),
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(stop(&mut child, "subprocess timed out"));
        }
        thread::sleep(remaining.min(PROCESS_POLL_INTERVAL));
    };

    // A descendant can keep writing after the command exits. Read only the observed length.
    let len = stdout
        .metadata()
        .map_err(|_| "cannot stat subprocess stdout")?
        .len();
    stdout
        .rewind()
        .map_err(|_| "cannot rewind subprocess stdout")?;
    let mut bytes = Vec::new();
    stdout
        .take(len)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read subprocess stdout")?;
    Ok((status, bytes))
}

/// 프로세스 종료와 회수를 시도하고, 실패하면 원래 진단에 정리 실패를 덧붙인다.
fn stop(child: &mut Child, reason: &str) -> String {
    if kill_and_reap(child) {
        reason.to_owned()
    } else {
        format!("{reason}; subprocess cleanup failed")
    }
}

#[cfg(unix)]
/// 프로세스 그룹에 종료 신호를 보내고 직접 실행한 자식 프로세스를 회수한다.
fn kill_and_reap(child: &mut Child) -> bool {
    // SAFETY: process_group(0) made the unreaped child's PID its process group ID.
    let signalled = unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) } == 0
        || io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    if !signalled && child.kill().is_err() {
        return false;
    }
    let reaped = child.wait().is_ok();
    signalled && reaped
}

#[cfg(not(unix))]
/// 직접 실행한 자식 프로세스를 종료하고 회수하며, 두 작업이 모두 성공해야 참이다.
fn kill_and_reap(child: &mut Child) -> bool {
    child.kill().is_ok() && child.wait().is_ok()
}
