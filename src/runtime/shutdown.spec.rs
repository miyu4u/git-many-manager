use super::*;
use test_case::test_case;

#[test_case(-1, false; "기한 직전에는 작업을 계속한다")]
#[test_case(0, true; "기한 시점에는 작업을 중단한다")]
#[test_case(1, true; "기한 이후에는 작업을 중단한다")]
fn deadline_boundary(offset: i64, expected: bool) {
    let deadline = Instant::now() + Duration::from_secs(1);
    let now = if offset < 0 {
        deadline - Duration::from_millis(offset.unsigned_abs())
    } else {
        deadline + Duration::from_millis(offset as u64)
    };
    assert_eq!(expired(deadline, now), expected);
}

#[test_case((); "서비스 매니저 제한은 worker 기한과 정리 여유를 포함한다")]
fn manager_limits(_: ()) {
    let systemd = include_str!("../../contrib/systemd/git-many-manager.service");
    let openrc = include_str!("../../contrib/openrc/git-many-manager");
    let plist = include_str!("../../contrib/launchd/org.example.git-many-manager.plist.example");
    let limit = systemd
        .lines()
        .find_map(|line| line.strip_prefix("TimeoutStopSec="))
        .unwrap()
        .trim_end_matches('s')
        .parse::<u64>()
        .unwrap();
    assert!(Duration::from_secs(limit) >= GRACE + Duration::from_secs(10));
    assert!(systemd.contains("KillMode=mixed"));
    assert!(openrc.contains(&format!("retry=\"TERM/{limit}/KILL/5\"")));
    assert!(openrc.contains("rc_cgroup_cleanup=\"yes\""));
    let timeout = plist
        .split("<key>ExitTimeOut</key>")
        .nth(1)
        .unwrap()
        .trim_start();
    assert!(timeout.starts_with(&format!("<integer>{limit}</integer>")));
}
