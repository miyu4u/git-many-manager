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

/// 표준 입력 설정을 유지하면서 프로세스의 제한된 출력을 수집한다.
/// # Errors
/// 실행·수집 오류, 시간 초과, 출력 한도 또는 종료 요청을 분류한다.
pub(crate) fn capture_bounded(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
) -> Result<(ExitStatus, Vec<u8>), &'static str> {
    use std::os::fd::AsRawFd;
    if crate::runtime::shutdown_requested() {
        return Err("cancelled");
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| "spawn")?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let fd = stdout.as_raw_fd();
    // SAFETY: stdout owns this descriptor throughout the polling loop.
    let ready = unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } >= 0;
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut eof = false;
    let mut buf = [0; 4096];
    let failure = loop {
        if !ready {
            break "capture";
        }
        if crate::runtime::shutdown_requested() {
            break "cancelled";
        }
        if Instant::now() >= deadline {
            break "timeout";
        }
        if !eof {
            match stdout.read(&mut buf) {
                Ok(0) => eof = true,
                Ok(n) => {
                    if bytes.len() + n > limit {
                        break "output_limit";
                    }
                    bytes.extend_from_slice(&buf[..n]);
                    continue;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) => {}
                Err(_) => break "capture",
            }
        }
        // Reserve the group ID through cleanup by observing exit before reaping.
        if eof {
            match exited(&child) {
                Ok(true) => {
                    let signalled = signal_group(&child) || exited_group_is_empty(&child);
                    let status = child.wait().map_err(|_| "cleanup")?;
                    return if signalled {
                        Ok((status, bytes))
                    } else {
                        Err("cleanup")
                    };
                }
                Ok(false) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break "capture",
            }
        }
        thread::sleep(
            PROCESS_POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())),
        );
    };
    if kill_and_reap(&mut child) {
        Err(failure)
    } else {
        Err("cleanup")
    }
}

fn exited(child: &Child) -> io::Result<bool> {
    // SAFETY: waitid writes through a valid pointer. Zero initialization covers WNOHANG.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            child.id(),
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result == 0 {
        Ok(unsafe { info.si_pid() } != 0)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// 프로세스를 종료하고 정리 실패를 진단에 덧붙인다.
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
    let signalled = signal_group(child);
    if !signalled && child.kill().is_err() {
        return false;
    }
    let reaped = child.wait().is_ok();
    signalled && reaped
}

#[cfg(unix)]
fn signal_group(child: &Child) -> bool {
    // SAFETY: process_group(0) made the unreaped child's PID its process group ID.
    (unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) } == 0)
        || io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(target_os = "macos")]
fn exited_group_is_empty(child: &Child) -> bool {
    // Darwin can return EPERM when the group contains only its exited leader.
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = [0 as libc::pid_t; 32];
    // SAFETY: errno belongs to this thread and the PID buffer is valid for its full length.
    let (bytes, errno) = unsafe {
        let errno = libc::__error();
        *errno = 0;
        let bytes = libc::proc_listpids(
            PROC_PGRP_ONLY,
            child.id(),
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as libc::c_int,
        );
        (bytes, *errno)
    };
    (bytes == 0 && errno == 0)
        || (bytes == std::mem::size_of::<libc::pid_t>() as libc::c_int
            && pids[0] == child.id() as libc::pid_t)
}

#[cfg(not(target_os = "macos"))]
fn exited_group_is_empty(_: &Child) -> bool {
    false
}

#[cfg(not(unix))]
/// 직접 실행한 자식 프로세스를 종료하고 회수하며, 두 작업이 모두 성공해야 참이다.
fn kill_and_reap(child: &mut Child) -> bool {
    child.kill().is_ok() && child.wait().is_ok()
}

#[cfg(test)]
#[path = "process.spec.rs"]
mod tests;
