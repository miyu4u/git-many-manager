use crate::fixture::{Fixture, wait_for};
use serde_json::{Value, json};
use std::fs;

#[test]
fn configured_jsonl_logs_rotate_and_preserve_clean_cli_output() {
    let f = Fixture::new();
    f.init_repo();
    fs::create_dir_all(&f.state).unwrap();
    fs::write(
        f.state.join("config.json"),
        serde_json::to_vec(&json!({
            "log": {"path": "logs/tasks.jsonl", "max_bytes": 1, "keep_files": 2},
            "scheduler": {"initial_spread_secs": 0, "jitter_enabled": false}
        }))
        .unwrap(),
    )
    .unwrap();
    f.add("1");
    let daemon = f.daemon("daemon");
    let log = f.state.join("logs/tasks.jsonl");
    let first = f.state.join("logs/tasks.jsonl.1");
    let second = f.state.join("logs/tasks.jsonl.2");
    wait_for(|| second.is_file() && first.is_file() && log.is_file());
    daemon.terminate();
    assert!(!f.state.join("logs/tasks.jsonl.3").exists());
    for path in [&log, &first, &second] {
        let text = fs::read_to_string(path).unwrap();
        assert!(!text.is_empty(), "empty log: {}", path.display());
        for line in text.lines() {
            let record: Value = serde_json::from_str(line).unwrap();
            let timestamp = record["timestamp"].as_str().unwrap();
            assert!(
                chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%d %H:%M:%S").is_ok(),
                "{timestamp}"
            );
            assert!(matches!(record["level"].as_str(), Some("info" | "error")));
            assert!(!record["message"].as_str().unwrap().is_empty());
        }
    }
    let status = f.ok(&["status", "--json"]);
    assert!(
        serde_json::from_slice::<Value>(&status.stdout)
            .unwrap()
            .is_array()
    );
    assert!(status.stderr.is_empty());
    let error = f
        .explicit()
        .args(["sync", f.tmp.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!error.status.success());
    assert!(error.stdout.is_empty());
    assert!(!error.stderr.is_empty());
    let error_record: Value =
        serde_json::from_str(fs::read_to_string(&log).unwrap().trim_end()).unwrap();
    assert_eq!(error_record["level"], "error");
    assert!(
        error_record["message"]
            .as_str()
            .unwrap()
            .contains("not registered")
    );
}

#[test]
fn invalid_log_configuration_fails_with_diagnostic() {
    let f = Fixture::new();
    fs::create_dir_all(&f.state).unwrap();
    for invalid in [
        r#"{"log":{"max_bytes":"not-a-number"}}"#,
        r#"{"log":{"max_bytes":0}}"#,
        r#"{"log":{"keep_files":101}}"#,
        r#"{"log":{"path":"../escape.jsonl"}}"#,
        r#"{"log":{"path":"registry.json"}}"#,
    ] {
        fs::write(f.state.join("config.json"), invalid).unwrap();
        let output = f.explicit().args(["status", "--json"]).output().unwrap();
        assert!(!output.status.success(), "{invalid}");
        assert!(output.stdout.is_empty(), "{invalid}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("config.json"),
            "{invalid}"
        );
        assert!(!f.state.join("operations.jsonl").exists());
    }
}

#[test]
fn rolling_respects_exact_size_and_zero_retention_expires_backups() {
    let f = Fixture::new();
    f.ok(&["status", "--json"]);
    let size = fs::metadata(f.state.join("operations.jsonl"))
        .unwrap()
        .len();
    let log = f.tmp.path().join("absolute/tasks.jsonl");
    let backup = log.with_extension("jsonl.1");
    let config = |keep_files| {
        fs::write(
            f.state.join("config.json"),
            json!({
                "log": {"path": log, "max_bytes": 2 * size, "keep_files": keep_files}
            })
            .to_string(),
        )
        .unwrap();
    };
    let length = |path: &std::path::Path| fs::metadata(path).unwrap().len();
    config(1);
    f.ok(&["status", "--json"]);
    f.ok(&["status", "--json"]);
    assert_eq!(length(&log), 2 * size);
    assert!(!backup.exists());

    f.ok(&["status", "--json"]);
    assert_eq!(length(&log), size);
    assert_eq!(length(&backup), 2 * size);

    config(0);
    f.ok(&["status", "--json"]);
    f.ok(&["status", "--json"]);
    assert_eq!(length(&log), size);
    assert!(!backup.exists());
}
