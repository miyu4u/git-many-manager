use super::{Schedule, Timing, backoff, initial_delay};
use crate::config::SchedulerConfig;
use std::time::{Duration, Instant};
use test_case::test_case;

#[test_case(0, 0; "분산 범위가 0이면 첫 실행을 늦추지 않는다")]
#[test_case(3, 3_000; "분산 범위를 양수로 정하면 최대값보다 일찍 예약한다")]
fn startup_delay(spread: u64, bound_ms: u64) {
    let delay = initial_delay(b"machine-1", 42, spread);
    assert_eq!(delay, initial_delay(b"machine-1", 42, spread));
    if bound_ms == 0 {
        assert_eq!(delay, Duration::ZERO);
    } else {
        assert!(delay < Duration::from_millis(bound_ms));
    }
}

#[test_case(1, 30; "첫 실패는 초기 백오프를 사용한다")]
#[test_case(2, 60; "두 번째 연속 실패에서 백오프를 두 배로 늘린다")]
#[test_case(u32::MAX, 900; "실패가 계속되어도 설정 상한을 넘지 않는다")]
fn backoff_increases_and_caps(failures: u32, expected: u64) {
    assert_eq!(backoff(SchedulerConfig::default(), failures), expected);
}

#[test_case(false, 30, 0; "지터를 끄면 설정 범위와 무관하게 지연을 추가하지 않는다")]
#[test_case(true, 0, 0; "지터가 켜져 있어도 범위가 0이면 지연을 추가하지 않는다")]
#[test_case(true, 3, 3; "지터를 켜면 설정 범위 안에서만 실행 시각이 늦어진다")]
fn jitter_respects_switch_and_bound(enabled: bool, range: u64, bound: u64) {
    let mut timing = Timing::new(SchedulerConfig {
        jitter_enabled: enabled,
        jitter_max_secs: range,
        ..SchedulerConfig::default()
    });
    let started = Instant::now();
    let finished = started + Duration::from_secs(1);
    let mut plan = Schedule {
        due: started,
        trigger: crate::sync_commit::Trigger::Initial,
        interval: 5,
        failures: 0,
    };
    for _ in 0..32 {
        timing.completed(&mut plan, started, finished, false);
        assert!(matches!(
            plan.trigger,
            crate::sync_commit::Trigger::Retry { failures: 1 }
        ));
        let retry_base = finished + Duration::from_secs(backoff(timing.policy, plan.failures));
        assert!(plan.due >= retry_base);
        assert!(plan.due <= retry_base + Duration::from_secs(bound));
        timing.completed(&mut plan, started, finished, true);
        assert!(matches!(
            plan.trigger,
            crate::sync_commit::Trigger::Periodic
        ));
        let normal_base = started + Duration::from_secs(5);
        assert!(plan.due >= normal_base);
        assert!(plan.due <= normal_base + Duration::from_secs(bound));
        assert_eq!(plan.failures, 0);
    }
}
