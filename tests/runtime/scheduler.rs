use crate::fixture::{Fixture, wait_for};
use serde_json::{Value, json};
use std::{
    fs,
    time::{Duration, Instant},
};

fn configure(f: &Fixture, scheduler: Value) {
    fs::create_dir_all(&f.state).unwrap();
    fs::write(
        f.state.join("config.json"),
        json!({"scheduler": scheduler}).to_string(),
    )
    .unwrap();
}

fn log_count(f: &Fixture, needle: &str) -> usize {
    fs::read_to_string(f.state.join("operations.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains(needle))
        .count()
}

#[test]
fn startup_spreads_registered_repositories_and_eventually_runs_all() {
    let controller = Fixture::new();
    configure(
        &controller,
        json!({
            "initial_spread_secs": 4, "jitter_enabled": false
        }),
    );
    let repos: Vec<_> = (0..8)
        .map(|_| {
            let repo = Fixture::new();
            repo.init_repo();
            controller.ok(&["add", repo.repo.to_str().unwrap(), "--interval", "10"]);
            fs::write(repo.repo.join("spread"), "scheduled\n").unwrap();
            repo
        })
        .collect();
    let daemon = controller.daemon("daemon");
    wait_for(|| {
        repos
            .iter()
            .any(|repo| repo.remote_file("spread").is_some())
    });
    assert!(
        repos
            .iter()
            .any(|repo| repo.remote_file("spread").is_none()),
        "all repositories ran together despite startup spread"
    );
    wait_for(|| {
        repos
            .iter()
            .all(|repo| repo.remote_file("spread").is_some())
    });
    daemon.terminate();
}

#[test]
fn zero_spread_and_disabled_or_bounded_jitter_allow_regular_runs() {
    for (enabled, max) in [(false, 30), (true, 1)] {
        let f = Fixture::new();
        configure(
            &f,
            json!({
                "initial_spread_secs": 0, "jitter_enabled": enabled, "jitter_max_secs": max
            }),
        );
        f.init_repo();
        f.add("1");
        fs::write(f.repo.join("first"), "one").unwrap();
        let started = Instant::now();
        let daemon = f.daemon("daemon");
        wait_for(|| f.remote_file("first").as_deref() == Some("one"));
        assert!(started.elapsed() < Duration::from_secs(8));
        fs::write(f.repo.join("second"), "two").unwrap();
        let next = Instant::now();
        wait_for(|| f.remote_file("second").as_deref() == Some("two"));
        assert!(
            next.elapsed() < Duration::from_secs(8),
            "jitter exceeded its bound"
        );
        daemon.terminate();
    }
}

#[test]
fn failure_retries_back_off_and_success_resets_the_delay() {
    let f = Fixture::new();
    configure(
        &f,
        json!({
            "initial_spread_secs": 0, "jitter_enabled": false,
            "backoff_initial_secs": 2, "backoff_max_secs": 4
        }),
    );
    f.init_repo();
    f.add("1");
    let remote = f.tmp.path().join("remote.git");
    let hidden = f.tmp.path().join("remote-hidden.git");
    fs::rename(&remote, &hidden).unwrap();
    let daemon = f.daemon("daemon");
    let first_retry = || log_count(&f, "repo-1: retry scheduled in 2s");
    let second_retry = || log_count(&f, "repo-1: retry scheduled in 4s");
    wait_for(|| first_retry() == 1);
    let first = Instant::now();
    wait_for(|| second_retry() >= 1);
    assert!(
        first.elapsed() >= Duration::from_millis(1700),
        "first retry was too early"
    );
    fs::write(f.repo.join("retry"), "recovered\n").unwrap();
    fs::rename(&hidden, &remote).unwrap();
    wait_for(|| log_count(&f, "sync completed") >= 1);
    assert_eq!(f.remote_file("retry").as_deref(), Some("recovered\n"));
    assert!(f.remote_commit_message().contains("\nSync-Trigger: scheduled-retry\nConsecutive-Failures: 2\nBackoff-Initial-Seconds: 2\nBackoff-Max-Seconds: 4\nJitter-Max-Seconds: 0\n"));
    fs::rename(&remote, &hidden).unwrap();
    wait_for(|| first_retry() >= 2);
    fs::rename(&hidden, &remote).unwrap();
    daemon.terminate();
}

#[test]
fn malformed_fetch_configuration_is_rejected() {
    let f = Fixture::new();
    fs::create_dir_all(&f.state).unwrap();
    for invalid in [
        json!({"min_interval_ms": 60_001}),
        json!({"max_concurrent": 0}),
        json!({"max_concurrent": 9}),
    ] {
        fs::write(
            f.state.join("config.json"),
            json!({"fetch": invalid}).to_string(),
        )
        .unwrap();
        let output = f.explicit().args(["status", "--json"]).output().unwrap();
        assert!(!output.status.success(), "{invalid}");
        assert!(output.stdout.is_empty(), "{invalid}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("fetch"),
            "{invalid}"
        );
    }
}

#[test]
fn malformed_scheduler_configuration_is_rejected() {
    let f = Fixture::new();
    fs::create_dir_all(&f.state).unwrap();
    for invalid in [
        json!({"initial_spread_secs": "four"}),
        json!({"jitter_enabled": "yes"}),
        json!({"jitter_max_secs": -1}),
        json!({"backoff_initial_secs": 10, "backoff_max_secs": 2}),
        json!({"unexpected": true}),
    ] {
        fs::write(
            f.state.join("config.json"),
            json!({"scheduler": invalid}).to_string(),
        )
        .unwrap();
        let output = f.explicit().args(["status", "--json"]).output().unwrap();
        assert!(!output.status.success(), "{invalid}");
        assert!(output.stdout.is_empty(), "{invalid}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("config.json"),
            "{invalid}"
        );
    }
}
