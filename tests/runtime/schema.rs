use crate::fixture::Fixture;
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn writable_state_directory_is_rejected_before_loading_configuration() {
    let f = Fixture::new();
    fs::create_dir(&f.state).unwrap();
    let config = f.state.join("config.json");
    fs::write(&config, "{").unwrap();

    for mode in [0o720, 0o702] {
        fs::set_permissions(&f.state, fs::Permissions::from_mode(mode)).unwrap();
        let output = f.explicit().args(["status", "--json"]).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("state directory must be owned by the current user"));
        assert!(!f.state.join("operations.jsonl").exists());
    }

    fs::set_permissions(&f.state, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_file(config).unwrap();
    assert_eq!(f.ok(&["status", "--json"]).stdout, b"[]\n");
}

#[test]
fn explicit_v1_and_unversioned_config_apply_the_same_settings_without_rewriting() {
    for version in ["", r#""schema_version": 1,"#] {
        let f = Fixture::new();
        fs::create_dir_all(&f.state).unwrap();
        let config = f.state.join("config.json");
        let input = format!(r#"{{{version} "log": {{"path": "custom.jsonl"}}}}"#);
        fs::write(&config, &input).unwrap();
        let output = f.ok(&["status", "--json"]);
        assert_eq!(output.stdout, b"[]\n");
        assert!(f.state.join("custom.jsonl").is_file());
        assert_eq!(fs::read_to_string(config).unwrap(), input);
    }
}

#[test]
fn unsupported_and_invalid_versions_fail_before_running_the_command() {
    let f = Fixture::new();
    fs::create_dir_all(&f.state).unwrap();
    let config = f.state.join("config.json");
    for (input, diagnostic) in [
        (
            r#"{"schema_version":2,"future_setting":true}"#,
            "unsupported schema_version 2",
        ),
        (r#"{"schema_version":0}"#, "unsupported schema_version 0"),
        ("[1]", "expected a JSON object"),
        (r#"{"schema_version":"1"}"#, "invalid config.json"),
        (r#"{"schema_version":null}"#, "invalid config.json"),
        (r#"{"schema_version":1.0}"#, "invalid config.json"),
        (
            r#"{"schema_version":1,"schema_version":2}"#,
            "duplicate field `schema_version`",
        ),
        (
            r#"{"schema_version":1,"future_setting":true}"#,
            "unknown field `future_setting`",
        ),
    ] {
        fs::write(&config, input).unwrap();
        let output = f.explicit().args(["status", "--json"]).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{input}");
        assert!(output.stdout.is_empty(), "{input}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(diagnostic), "{input}: {stderr}");
        assert!(!f.state.join("operations.jsonl").exists(), "{input}");
        assert_eq!(fs::read_to_string(&config).unwrap(), input);
    }
}
