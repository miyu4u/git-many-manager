use super::*;
use std::{sync::mpsc, time::Duration};
use test_case::test_case;

fn stores(interval: u64, concurrency: u8) -> (tempfile::TempDir, Store, Store) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("config.json"),
        format!(r#"{{"fetch":{{"min_interval_ms":{interval},"max_concurrent":{concurrency}}}}}"#),
    )
    .unwrap();
    let first = Store::open(Some(dir.path().into())).unwrap();
    let second = Store::open(Some(dir.path().into())).unwrap();
    (dir, first, second)
}

#[test_case((); "프로토콜과 사용자 또는 포트가 달라도 같은 호스트로 정규화한다")]
fn equivalent_network_addresses_share_normalized_host(_: ()) {
    for url in [
        "https://EXAMPLE.com:8443/org/repo",
        "ssh://alice@example.COM:2222/org/repo",
        "git@example.com:org/repo",
        "git://Example.Com/org/repo",
    ] {
        assert_eq!(hostname(url).unwrap(), "example.com");
    }
    assert_eq!(
        hostname("ssh://user@[2001:DB8::1]:22/a").unwrap(),
        "2001:db8::1"
    );
    assert_eq!(hostname("user@[2001:db8::1]:repo").unwrap(), "2001:db8::1");
    assert_eq!(
        hostname("git@example.com:repo@backup").unwrap(),
        "example.com"
    );
    assert!(hostname("ftp://example.com/repo").is_err());
    assert!(hostname("ssh://example.com:bad/repo").is_err());
}

#[test_case((); "독립 상태 핸들이 같은 호스트의 슬롯을 공유하고 다른 호스트는 차단하지 않는다")]
fn independent_stores_share_slots_but_hosts_are_isolated(_: ()) {
    let (_dir, first, second) = stores(0, 1);
    let permit = acquire(&first, "ssh://user@EXAMPLE.com:22/repo").unwrap();
    let other = acquire(&second, "https://another.example/repo").unwrap();
    drop(other);
    let (tx, rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        let result = acquire(&second, "git@example.com:repo");
        tx.send(result.is_ok()).unwrap();
    });
    assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
    drop(permit);
    assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap());
    worker.join().unwrap();
}

#[test_case((); "프로세스 간 시작 시각을 공유하며 손상이나 시계 역행을 감지하면 진입을 거부한다")]
fn interval_survives_reopen_and_corruption_fails_closed(_: ()) {
    let (dir, first, second) = stores(200, 2);
    drop(acquire(&first, "https://example.com/repo").unwrap());
    let path = dir.path().join(format!("{}.timestamp", key("example.com")));
    let before: u128 = fs::read_to_string(&path).unwrap().trim().parse().unwrap();
    drop(acquire(&second, "ssh://git@example.com/repo").unwrap());
    let after: u128 = fs::read_to_string(&path).unwrap().trim().parse().unwrap();
    assert!(after - before >= 200);
    fs::write(&path, "broken\n").unwrap();
    assert!(acquire(&first, "git@example.com:repo").is_err());
    fs::write(&path, format!("{}\n", u128::MAX)).unwrap();
    assert!(acquire(&second, "git@example.com:repo").is_err());
}
