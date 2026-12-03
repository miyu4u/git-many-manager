use super::*;
use test_case::test_case;

#[test_case((); "에이전트가 돌아오면 데몬이 미완료 충돌을 해결하고 원격에 게시한다")]
fn retries_conflict_on_daemon_restart(_: ()) {
    let f = Fixture::new();
    let agent = f.script();
    fs::write(&agent, "#!/bin/sh\nexit 75\n").unwrap();
    f.add(&["--agent", "omp", "--agent-bin", agent.to_str().unwrap()]);
    f.upstream_change("shared", "remote\n");
    let remote = git(&f.remote, &["rev-parse", "main"]);
    fs::write(f.local.join("shared"), "local\n").unwrap();
    let out = f.output(&["sync", f.local.to_str().unwrap()]);
    assert!(!out.status.success());
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    let local = git(&f.local, &["rev-parse", "HEAD"]);
    f.script();

    let daemon = Daemon(
        f.cmd()
            .arg("daemon")
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(45);
    while git(&f.remote, &["rev-parse", "main"]) == remote {
        assert!(Instant::now() < deadline, "{}", f.ok(&["status", "--json"]));
        std::thread::sleep(Duration::from_millis(50));
    }
    daemon.stop();
    daemon.wait_success();

    assert_eq!(git(&f.remote, &["rev-parse", "main^1"]), local);
    assert_eq!(git(&f.remote, &["rev-parse", "main^2"]), remote);
    assert_eq!(git(&f.remote, &["show", "main:shared"]), "merged");
    assert_eq!(super::reconcile::status(&f)["state"], "ready");
}

#[test_case((); "자동 게시 모드가 기존 대기 커밋과 전진한 원격을 재통합해 게시한다")]
fn publishes_reconciled_pending_without_commands(_: ()) {
    let f = Fixture::new();
    f.add(&[]);
    git(
        &f.local,
        &["commit", "--allow-empty", "-m", "local snapshot"],
    );
    let pending = git(&f.local, &["rev-parse", "main"]);
    f.upstream_change("later", "new upstream work\n");
    let upstream = git(&f.remote, &["rev-parse", "main"]);
    let state = f.tmp.path().join("state");
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("registry.json")).unwrap()).unwrap();
    let entry = serde_json::json!({
        "hold": { "state": "pending", "commit": pending, "module": null,
                  "target": registry["repos"][0]["target"] },
    });
    fs::write(
        state.join("repo-1.json"),
        serde_json::to_vec(&entry).unwrap(),
    )
    .unwrap();

    f.sync();

    assert_eq!(git(&f.remote, &["rev-parse", "main^1"]), pending);
    assert_eq!(git(&f.remote, &["rev-parse", "main^2"]), upstream);
    assert_eq!(super::reconcile::status(&f)["state"], "ready");
}
