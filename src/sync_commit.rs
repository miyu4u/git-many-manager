use crate::{
    Repo,
    config::{COMMIT_TIME_FORMAT, SchedulerConfig},
};
use chrono::Local;

/// 커밋을 만든 동기화 실행의 직접적인 원인이다.
#[derive(Clone, Copy)]
pub(crate) enum Trigger {
    Manual,
    Initial,
    Periodic,
    Retry { failures: u32 },
}

/// 동기화 실행 원인과 해당 작업에 적용되는 정책을 Git 커밋 본문에 담는다.
pub(crate) struct CommitNote {
    policy: String,
}

impl CommitNote {
    /// 등록 정책과 실행 원인을 구성하며 저장소 경로, 원격 URL, 비밀값은 기록하지 않는다.
    pub(crate) fn new(trigger: Trigger, repo: &Repo, scheduler: SchedulerConfig) -> Self {
        let interval = repo.interval;
        let auto_push = repo.auto_push;
        let jitter = if scheduler.jitter_enabled {
            scheduler.jitter_max_secs
        } else {
            0
        };
        let detail = match trigger {
            Trigger::Manual => "Sync-Trigger: manual".into(),
            Trigger::Initial => format!(
                "Sync-Trigger: scheduled-initial\nInitial-Spread-Max-Seconds: {}",
                interval.min(scheduler.initial_spread_secs)
            ),
            Trigger::Periodic => {
                format!("Sync-Trigger: scheduled-periodic\nJitter-Max-Seconds: {jitter}")
            }
            Trigger::Retry { failures } => format!(
                "Sync-Trigger: scheduled-retry\nConsecutive-Failures: {failures}\nBackoff-Initial-Seconds: {}\nBackoff-Max-Seconds: {}\nJitter-Max-Seconds: {jitter}",
                scheduler.backoff_initial_secs, scheduler.backoff_max_secs
            ),
        };
        Self {
            policy: format!(
                "{detail}\nInterval-Seconds: {interval}\nConflict-Auto-Push: {auto_push}"
            ),
        }
    }

    /// 커밋 직전의 로컬 시각을 초 및 UTC 오프셋까지 기록한다.
    pub(crate) fn message(&self, subject: &str) -> String {
        let timestamp = Local::now().format(COMMIT_TIME_FORMAT);
        format!("{subject}\n\nSync-Time: {timestamp}\n{}", self.policy)
    }
}
