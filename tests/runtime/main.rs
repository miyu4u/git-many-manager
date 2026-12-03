mod fetch;
mod fixture;
mod logging;
mod scheduler;
mod schema;
mod shutdown;

use fixture::{Fixture, Guard, wait_for};
use serde_json::Value;
use std::{fs, process::Stdio};

#[test]
fn help_does_not_create_state() {
    let f = Fixture::new();
    for command in [
        "", "add", "status", "sync", "approve", "resume", "remove", "daemon", "run",
    ] {
        let mut args = vec!["--help"];
        if !command.is_empty() {
            args.insert(0, command);
        }
        let output = f.command().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("Usage:"));
        assert!(!f.home.join(".local").exists());
        assert!(!f.tmp.path().join("xdg").exists());
    }
}

#[test]
fn version_flags_print_package_version_without_creating_state() {
    let f = Fixture::new();
    let expected = concat!("git-many-manager ", env!("CARGO_PKG_VERSION"), "\n");
    for flag in ["-v", "--version", "-V"] {
        let output = f.command().arg(flag).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{flag}");
        assert_eq!(output.stdout, expected.as_bytes(), "{flag}");
        assert!(output.stderr.is_empty(), "{flag}");
        assert!(!f.home.join(".local").exists(), "{flag}");
    }

    let help = f.command().arg("--help").output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("-v, --version"));
}

#[test]
fn invalid_arguments_report_usage_on_stderr_without_creating_state() {
    let f = Fixture::new();
    let output = f.command().arg("--unknown-option").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("error:"));
    assert!(stderr.contains("--unknown-option"));
    assert!(stderr.contains("Usage:"));
    assert!(!f.home.join(".local").exists());
}

#[test]
fn home_default_ignores_xdg_and_override_persists_registry() {
    let f = Fixture::new();
    let output = f.command().args(["status", "--json"]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        serde_json::json!([])
    );
    assert!(f.home.join(".local/state/git-many-manager").is_dir());
    let default_log = fs::read_to_string(
        f.home
            .join(".local/state/git-many-manager/operations.jsonl"),
    )
    .unwrap();
    let record: Value = serde_json::from_str(default_log.trim_end()).unwrap();
    assert_eq!(record["message"], "status completed");
    assert!(!f.tmp.path().join("xdg/git-many-manager").exists());
    f.init_repo();
    f.add("30");
    let output = f.ok(&["status", "--json"]);
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status.as_array().unwrap().len(), 1);
    assert_eq!(
        status[0]["path"],
        fs::canonicalize(&f.repo).unwrap().to_str().unwrap()
    );
    assert_eq!(status[0]["state"], "ready");
    assert_eq!(status[0]["interval"], 30);
    assert!(f.state.join("registry.json").is_file());
    let registry: Value =
        serde_json::from_slice(&fs::read(f.state.join("registry.json")).unwrap()).unwrap();
    assert_eq!(registry["repos"][0]["path"], status[0]["path"]);
    assert_eq!(registry["repos"][0]["interval"], 30);
    let default = f.command().args(["status", "--json"]).output().unwrap();
    assert!(default.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&default.stdout).unwrap(),
        serde_json::json!([])
    );
    let bad = f
        .explicit()
        .args(["sync", f.tmp.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(bad.stdout.is_empty());
    assert!(!bad.stderr.is_empty());
}

#[test]
fn daemon_and_run_are_singletons_release_lock_and_process_new_registration() {
    let f = Fixture::new();
    f.immediate_scheduler();
    f.init_repo();
    // Starting empty proves the running scheduler reloads the registry.
    let daemon = f.daemon("daemon");
    f.add("1");
    wait_for(|| {
        fs::read(f.state.join("repo-1.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|v| v["last"].is_string())
    });
    wait_for(|| f.state.join("operations.jsonl").is_file());
    let mut competing = Guard(
        f.explicit()
            .arg("run")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut exit = None;
    wait_for(|| {
        exit = competing.0.try_wait().unwrap();
        exit.is_some()
    });
    assert!(!exit.unwrap().success());
    daemon.terminate();
    let logs = fs::read_to_string(f.state.join("operations.jsonl")).unwrap();
    assert!(logs.contains("daemon stopped"));
    // A new run must acquire the same lock and process a fresh local change.
    fs::write(f.repo.join("new-file"), "scheduled\n").unwrap();
    let alias = f.daemon("run");
    wait_for(|| f.remote_file("new-file").as_deref() == Some("scheduled\n"));
    let initial = f.remote_commit_message();
    assert!(initial.contains(
        "\nSync-Trigger: scheduled-initial\nInitial-Spread-Max-Seconds: 0\nInterval-Seconds: 1\n"
    ));
    fs::write(f.repo.join("new-file"), "periodic\n").unwrap();
    wait_for(|| f.remote_file("new-file").as_deref() == Some("periodic\n"));
    assert!(f.remote_commit_message().contains(
        "\nSync-Trigger: scheduled-periodic\nJitter-Max-Seconds: 0\nInterval-Seconds: 1\n"
    ));
    let mut competing = Guard(
        f.explicit()
            .arg("daemon")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut exit = None;
    wait_for(|| {
        exit = competing.0.try_wait().unwrap();
        exit.is_some()
    });
    assert!(!exit.unwrap().success());
    alias.terminate();
}

#[test]
fn daemon_respects_individual_intervals_after_initial_sync() {
    let fast = Fixture::new();
    let slow = Fixture::new();
    fast.immediate_scheduler();
    fast.init_repo();
    slow.init_repo();
    fast.add("1");
    fast.ok(&["add", slow.repo.to_str().unwrap(), "--interval", "60"]);
    for f in [&fast, &slow] {
        fs::write(f.repo.join("first"), "initial cycle\n").unwrap();
    }
    let daemon = fast.daemon("daemon");
    wait_for(|| {
        [&fast, &slow]
            .iter()
            .all(|f| f.remote_file("first").is_some())
    });
    for f in [&fast, &slow] {
        fs::write(f.repo.join("next"), "second cycle\n").unwrap();
    }
    wait_for(|| fast.remote_file("next").as_deref() == Some("second cycle\n"));
    daemon.terminate();
    assert_eq!(slow.remote_file("next"), None);
    assert_eq!(
        fs::read_to_string(slow.repo.join("next")).unwrap(),
        "second cycle\n"
    );
}
