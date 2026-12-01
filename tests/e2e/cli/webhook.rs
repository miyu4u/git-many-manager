use super::*;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread::{self, JoinHandle},
};

fn receiver(status: &'static str) -> (String, JoinHandle<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "no loopback webhook request");
                    thread::sleep(Duration::from_millis(20));
                }
                Err(err) => panic!("cannot accept request: {err}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut request = BufReader::new(&mut stream);
        let mut line = String::new();
        request.read_line(&mut line).unwrap();
        assert!(line.starts_with("POST /hook "));
        let mut content_length = None;
        loop {
            line.clear();
            assert_ne!(
                request.read_line(&mut line).unwrap(),
                0,
                "incomplete headers"
            );
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; content_length.unwrap()];
        request.read_exact(&mut body).unwrap();
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        serde_json::from_slice(&body).unwrap()
    });
    (url, handle)
}

fn assert_message(handle: JoinHandle<Value>, event: &str) {
    let body = handle.join().unwrap();
    let content = body["content"].as_str().unwrap();
    assert!(
        content.contains("repo-1") && content.contains(event),
        "{content}"
    );
    assert_eq!(body["allowed_mentions"]["parse"], serde_json::json!([]));
}

fn state(f: &Fixture) -> Value {
    serde_json::from_slice(&fs::read(f.tmp.path().join("state/repo-1.json")).unwrap()).unwrap()
}

fn conflict(f: &Fixture) {
    f.upstream_change("shared", "remote\n");
    fs::write(f.local.join("shared"), "local\n").unwrap();
}

#[test]
fn default_conflict_resolution_pushes_and_retries_a_missing_override() {
    let f = Fixture::new();
    let script = f.script();
    f.add(&[
        "--agent",
        "omp",
        "--agent-bin",
        script.to_str().unwrap(),
        "--webhook-env",
        "GMM_TEST_WEBHOOK",
    ]);
    conflict(&f);
    let first = f
        .cmd()
        .env_remove("GMM_TEST_WEBHOOK")
        .args(["sync", f.local.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&first.stdout).trim(),
        "conflict_resolved"
    );
    assert_eq!(state(&f)["pending_event"], "conflict_resolved");

    let (url, request) = receiver("204 No Content");
    let out = f
        .cmd()
        .env("GMM_TEST_WEBHOOK", &url)
        .args(["sync", f.local.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(git(&f.remote, &["show", "main:shared"]), "merged");
    assert_message(request, "conflict_resolved");
    assert!(state(&f)["pending_event"].is_null());
}

#[test]
fn default_webhook_env_file_process_precedence_and_repo_override_use_loopback() {
    for source in ["file", "process", "repo"] {
        let f = Fixture::new();
        let script = f.script();
        let mut args = vec!["--agent", "omp", "--agent-bin", script.to_str().unwrap()];
        if source == "repo" {
            args.extend(["--webhook-env", "GMM_E2E_OVERRIDE"]);
        }
        f.add(&args);
        conflict(&f);

        let (url, request) = receiver("204 No Content");
        let invalid = "http://example.invalid/not-selected";
        let file_url = if source == "file" {
            url.as_str()
        } else {
            invalid
        };
        fs::write(
            f.tmp.path().join("state/.env"),
            format!("DISCORD_WEBHOOK_URL=\"{file_url}\"\n"),
        )
        .unwrap();
        let mut cmd = f.cmd();
        if source == "process" {
            cmd.env("DISCORD_WEBHOOK_URL", &url);
        } else if source == "repo" {
            cmd.env("DISCORD_WEBHOOK_URL", invalid)
                .env("GMM_E2E_OVERRIDE", &url);
        }
        let output = cmd
            .args(["sync", f.local.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_message(request, "conflict_resolved");
        assert_eq!(git(&f.remote, &["show", "main:shared"]), "merged");
    }
}

#[test]
fn newest_event_replaces_failed_delivery_and_retries_while_on_hold() {
    let f = Fixture::new();
    let script = f.script();
    f.add(&[
        "--agent",
        "omp",
        "--agent-bin",
        script.to_str().unwrap(),
        "--auto-push",
        "false",
    ]);
    let state_dir = f.tmp.path().join("state");
    let env_file = state_dir.join(".env");
    let invalid = "http://example.invalid/private-token";
    fs::write(&env_file, format!("DISCORD_WEBHOOK_URL='{invalid}'\n")).unwrap();
    git(
        &f.local,
        &[
            "remote",
            "set-url",
            "origin",
            f.tmp.path().join("wrong").to_str().unwrap(),
        ],
    );
    let rejected = f.output(&["sync", f.local.to_str().unwrap()]);
    assert!(!rejected.status.success());
    let diagnostic = String::from_utf8_lossy(&rejected.stderr);
    assert!(diagnostic.contains("webhook delivery failed"));
    assert!(!diagnostic.contains("private-token"));
    assert_eq!(state(&f)["pending_event"], "sync_failed");
    assert!(
        !fs::read_to_string(state_dir.join("operations.jsonl"))
            .unwrap()
            .contains("private-token")
    );
    assert!(
        !fs::read_to_string(state_dir.join("registry.json"))
            .unwrap()
            .contains("private-token")
    );
    git(
        &f.local,
        &["remote", "set-url", "origin", f.remote.to_str().unwrap()],
    );

    conflict(&f);
    let (url, request) = receiver("503 Service Unavailable");
    fs::write(&env_file, format!("DISCORD_WEBHOOK_URL={url}\n")).unwrap();
    let outcome = f.output(&["sync", f.local.to_str().unwrap()]);
    assert!(outcome.status.success());
    assert_eq!(String::from_utf8_lossy(&outcome.stdout).trim(), "pending");
    assert!(String::from_utf8_lossy(&outcome.stderr).contains("HTTP 503"));
    assert_message(request, "approval_required");
    assert_eq!(state(&f)["pending_event"], "approval_required");
    assert_eq!(git(&f.remote, &["show", "main:shared"]), "remote");

    let (url, request) = receiver("204 No Content");
    fs::write(&env_file, format!("DISCORD_WEBHOOK_URL={url}\n")).unwrap();
    assert_eq!(f.sync().trim(), "pending");
    assert_message(request, "approval_required");
    assert!(state(&f)["pending_event"].is_null());
    assert_eq!(git(&f.remote, &["show", "main:shared"]), "remote");
}
