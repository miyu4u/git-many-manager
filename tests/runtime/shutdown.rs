use crate::fixture::{Fixture, wait_for};
use std::{
    fs,
    io::Read,
    net::TcpListener,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use test_case::test_case;

#[test_case((); "SIGTERM 후 fetch 실행과 슬롯 대기를 공통 기한 안에 중단하고 재시작한다")]
fn shutdown_cancels_fetch_and_capacity_wait(_: ()) {
    let f = Fixture::new();
    let g = Fixture::new();
    f.init_repo();
    g.init_repo();
    f.immediate_scheduler();
    fs::write(f.state.join("config.json"), r#"{"scheduler":{"initial_spread_secs":0,"jitter_enabled":false},"fetch":{"max_concurrent":1,"min_interval_ms":0}}"#).unwrap();
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let url = format!("http://{}/repo.git", socket.local_addr().unwrap());
    for fixture in [&f, &g] {
        fixture.git(&fixture.repo, &["remote", "set-url", "origin", &url]);
        f.ok(&["add", fixture.repo.to_str().unwrap(), "--interval", "10"]);
    }
    let mut daemon = f.daemon("daemon");
    let mut stream = None;
    wait_for(|| match socket.accept() {
        Ok((client, _)) => {
            stream = Some(client);
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(e) => panic!("accept: {e}"),
    });
    let mut stream = stream.unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut request = [0; 8192];
    assert!(stream.read(&mut request).unwrap() > 0);
    // 첫 fetch가 슬롯을 보유하는 동안 두 번째 worker가 슬롯 대기에 진입한다.
    thread::sleep(Duration::from_millis(500));
    let start = Instant::now();
    assert!(
        Command::new("kill")
            .args(["-TERM", &daemon.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let exit = loop {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(40),
            "daemon exceeded shutdown bound"
        );
        thread::sleep(Duration::from_millis(25));
    };
    assert!(!exit.success());
    assert!(start.elapsed() >= Duration::from_secs(29));
    assert_eq!(
        stream.read(&mut request).unwrap(),
        0,
        "fetch descendants retained HTTP connection"
    );
    assert!(
        socket.accept().is_err(),
        "queued worker started another fetch after deadline"
    );
    let log = fs::read_to_string(f.state.join("operations.jsonl")).unwrap();
    assert_eq!(
        log.matches("sync started").count(),
        2,
        "scheduler assigned work after SIGTERM"
    );
    assert!(log.contains("daemon shutdown deadline exceeded"));
    // 다음 프로세스가 daemon·repository·fetch 슬롯 잠금을 다시 얻을 수 있다.
    drop(stream);
    drop(socket);
    let next = f.daemon("daemon");
    thread::sleep(Duration::from_millis(500));
    next.terminate();
    let output = f
        .explicit()
        .args(["sync", f.repo.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&output.stderr).contains("repository is busy"));
}
