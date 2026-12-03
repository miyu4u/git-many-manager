use super::*;
use test_case::test_case;

fn signal(daemon: &Daemon, name: &str) {
    assert!(
        Command::new("kill")
            .args([name, &daemon.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
}

struct AgentGroup(libc::pid_t);

impl Drop for AgentGroup {
    fn drop(&mut self) {
        // The fixture agent is its own process-group leader.
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

fn agent_group(marker: &Path) -> AgentGroup {
    let mut group = None;
    wait_until(|| {
        group = fs::read_to_string(marker)
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .map(AgentGroup);
        group.is_some()
    });
    group.unwrap()
}

fn process_running(pid: &str) -> bool {
    let output = Command::new("ps")
        .args(["-p", pid, "-o", "stat="])
        .output()
        .unwrap();
    let status = String::from_utf8_lossy(&output.stdout);
    !status.trim().is_empty() && !status.trim().starts_with('Z')
}

#[test_case((); "실행 중 강제 종료한 agent 그룹을 운영자가 회수한 뒤 잠금과 복구 상태를 재사용한다")]
fn forced_active_agent_recovery(_: ()) {
    for _ in 0..2 {
        let f = Fixture::new();
        let marker = f.tmp.path().join("started");
        let script = f.script();
        fs::write(
            &script,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 120\n",
                marker.display()
            ),
        )
        .unwrap();
        f.add(&[
            "--agent",
            "omp",
            "--agent-bin",
            script.to_str().unwrap(),
            "--auto-push",
            "false",
        ]);
        fs::write(
            f.tmp.path().join("state/config.json"),
            r#"{"scheduler":{"initial_spread_secs":0,"jitter_enabled":false}}"#,
        )
        .unwrap();
        f.upstream_change("shared", "remote\n");
        fs::write(f.local.join("shared"), "local\n").unwrap();
        let remote = git(&f.remote, &["rev-parse", "main"]);
        let mut daemon = f.daemon();
        let group = agent_group(&marker);
        let pid = group.0.to_string();
        signal(&daemon, "-KILL");
        assert!(!daemon.0.wait().unwrap().success());
        // SIGKILL skips daemon cleanup; emulate the documented operator cleanup.
        drop(group);
        wait_until(|| !process_running(&pid));
        fs::write(&script, "#!/bin/sh\nprintf 'merged\\n' > shared\n").unwrap();
        let output = f.output(&["sync", f.local.to_str().unwrap()]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
        let next = f.daemon();
        std::thread::sleep(Duration::from_millis(300));
        next.stop();
        next.wait_success();
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    }
}

#[test_case(false; "SIGTERM 중 장시간 agent를 완료하고 미승인 커밋을 보존한다")]
#[test_case(true; "SIGTERM 기한 초과 시 agent 프로세스 그룹을 중단하고 복구 상태를 보존한다")]
fn agent_shutdown(deadline: bool) {
    let f = Fixture::new();
    let marker = f.tmp.path().join("started");
    let release = f.tmp.path().join("release");
    let descendant = f.tmp.path().join("descendant");
    let script = f.script();
    let spawn_descendant = if deadline {
        format!("sleep 120 &\necho $! > '{}'\n", descendant.display())
    } else {
        String::new()
    };
    fs::write(&script, format!("#!/bin/sh\nset -eu\n{spawn_descendant}echo $$ > '{}'\nwhile test ! -f '{}'; do sleep 0.1; done\nprintf 'merged\\n' > shared\n", marker.display(), release.display())).unwrap();
    f.add(&[
        "--agent",
        "omp",
        "--agent-bin",
        script.to_str().unwrap(),
        "--auto-push",
        "false",
    ]);
    fs::write(
        f.tmp.path().join("state/config.json"),
        r#"{"scheduler":{"initial_spread_secs":0,"jitter_enabled":false}}"#,
    )
    .unwrap();
    f.upstream_change("shared", "remote\n");
    fs::write(f.local.join("shared"), "local\n").unwrap();
    let remote = git(&f.remote, &["rev-parse", "main"]);
    let mut daemon = f.daemon();
    let group = agent_group(&marker);
    let started = Instant::now();
    signal(&daemon, "-TERM");
    if !deadline {
        std::thread::sleep(Duration::from_millis(300));
        fs::write(&release, "").unwrap();
    }
    let status = loop {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            break status;
        }
        assert!(started.elapsed() < Duration::from_secs(40));
        std::thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(status.success(), !deadline);
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap();
    if deadline {
        assert!(state["hold"].is_object());
        let descendant = fs::read_to_string(descendant).unwrap();
        wait_until(|| {
            !process_running(&group.0.to_string()) && !process_running(descendant.trim())
        });
        let output = f.output(&["sync", f.local.to_str().unwrap()]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
    } else {
        assert_eq!(state["hold"]["state"], "pending");
        let pending = git(&f.local, &["rev-parse", "HEAD"]);
        for forced in [true, false, true, false] {
            let mut next = f.daemon();
            std::thread::sleep(Duration::from_millis(500));
            assert!(next.0.try_wait().unwrap().is_none(), "restart failed");
            if forced {
                signal(&next, "-KILL");
                assert!(!next.0.wait().unwrap().success());
            } else {
                next.stop();
                next.wait_success();
            }
            let state: serde_json::Value =
                serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap())
                    .unwrap();
            assert_eq!(state["hold"]["state"], "pending");
            assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), pending);
            assert_eq!(git(&f.remote, &["rev-parse", "main"]), remote);
        }
        f.ok(&["approve", f.local.to_str().unwrap()]);
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), pending);
    }
}
