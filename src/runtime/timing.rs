use crate::{Repo, config::SchedulerConfig, sync_commit::Trigger};
use std::{
    hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState},
    time::{Duration, Instant},
};

pub(super) struct Schedule {
    pub(super) due: Instant,
    pub(super) trigger: Trigger,
    interval: u64,
    failures: u32,
}

pub(super) struct Timing {
    policy: SchedulerConfig,
    machine: Vec<u8>,
    random: RandomState,
    sequence: u64,
}

impl Timing {
    /// 기기 식별자와 이 데몬 실행에만 쓰는 랜덤 지터 시드를 준비한다.
    pub(super) fn new(policy: SchedulerConfig) -> Self {
        Self {
            policy,
            machine: hostname(),
            random: RandomState::new(),
            sequence: 0,
        }
    }

    /// 새 등록의 첫 실행을 기기와 저장소에 따른 고정 오프셋만큼 늦춘다.
    pub(super) fn initial(&self, repo: &Repo, now: Instant) -> Schedule {
        Schedule {
            due: now
                + initial_delay(
                    &self.machine,
                    (&repo.path, repo.id),
                    repo.interval.min(self.policy.initial_spread_secs),
                ),
            interval: repo.interval,
            failures: 0,
            trigger: Trigger::Initial,
        }
    }

    /// 연속 실패 횟수를 갱신하고 정상 실행 또는 재시도의 시작 가능 시각을 지정한다.
    pub(super) fn completed(
        &mut self,
        plan: &mut Schedule,
        started: Instant,
        finished: Instant,
        success: bool,
    ) {
        let jitter = if self.policy.jitter_enabled && self.policy.jitter_max_secs != 0 {
            self.sequence = self.sequence.wrapping_add(1);
            self.random.hash_one(self.sequence) % (self.policy.jitter_max_secs + 1)
        } else {
            0
        };
        let (anchor, delay) = if success {
            plan.failures = 0;
            plan.trigger = Trigger::Periodic;
            (started, plan.interval)
        } else {
            plan.failures = plan.failures.saturating_add(1);
            plan.trigger = Trigger::Retry {
                failures: plan.failures,
            };
            (
                finished,
                plan.interval.max(backoff(self.policy, plan.failures)),
            )
        };
        plan.due = anchor + Duration::from_secs(delay + jitter);
    }
}

/// 기기와 등록 키를 해시해 지정 범위 안의 밀리초 단위 시작 오프셋을 계산한다.
fn initial_delay(machine: &[u8], repo: impl Hash, spread_secs: u64) -> Duration {
    if spread_secs == 0 {
        return Duration::ZERO;
    }
    let mut hash = DefaultHasher::new();
    machine.hash(&mut hash);
    repo.hash(&mut hash);
    Duration::from_millis(hash.finish() % (spread_secs * 1_000))
}

/// 첫 실패부터 두 배씩 늘리되 설정된 백오프 상한과 정수 범위를 넘지 않는다.
fn backoff(policy: SchedulerConfig, failures: u32) -> u64 {
    let factor = 1u64 << failures.saturating_sub(1).min(63);
    policy
        .backoff_initial_secs
        .saturating_mul(factor)
        .min(policy.backoff_max_secs)
}

/// 초기 분산에 사용할 시스템 호스트 이름을 반환한다.
fn hostname() -> Vec<u8> {
    let mut name = [0u8; 256];
    // SAFETY: gethostname에는 쓰기 가능한 배열의 주소와 길이를 전달한다.
    if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } != 0 {
        return Vec::new();
    }
    name.into_iter().take_while(|&byte| byte != 0).collect()
}

#[cfg(test)]
#[path = "timing.spec.rs"]
mod tests;
