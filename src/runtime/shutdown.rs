use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 종료 요청 이후 진행 중 작업에 부여하는 공통 유예 시간이다.
const GRACE: Duration = Duration::from_secs(30);
static DEADLINE: OnceLock<Instant> = OnceLock::new();

/// 종료 요청이 관측되면 전체 worker가 공유하는 기한을 한 번 설정한다.
pub(crate) fn begin() {
    DEADLINE.get_or_init(|| Instant::now() + GRACE);
}

/// 종료 기한이 지나면 새 하위 작업과 대기를 중단한다.
///
/// # Errors
/// 데몬 종료 기한이 지나면 오류를 반환한다.
pub(crate) fn check() -> Result<(), String> {
    if super::STOP.load(std::sync::atomic::Ordering::Relaxed) {
        begin();
    }
    if DEADLINE
        .get()
        .is_some_and(|deadline| expired(*deadline, Instant::now()))
    {
        Err("daemon shutdown deadline exceeded".into())
    } else {
        Ok(())
    }
}

fn expired(deadline: Instant, now: Instant) -> bool {
    now >= deadline
}

#[cfg(test)]
#[path = "shutdown.spec.rs"]
mod tests;
