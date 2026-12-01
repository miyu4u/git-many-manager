use std::os::unix::fs::PermissionsExt;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

pub(crate) mod commit_message;
mod reconcile;
#[cfg(feature = "test-fault-injection")]
mod reconcile_faults;
mod recovery;
mod recovery_extra;
mod recovery_part2;
mod registration;
mod shutdown;
mod status;
mod sync;
mod webhook;

fn isolated(command: &mut Command) -> &mut Command {
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("DISCORD_WEBHOOK_URL")
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = isolated(&mut Command::new("git"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap().trim().to_owned()
}

struct Daemon(Child);

impl Daemon {
    fn stop(&self) {
        // SAFETY: The guard owns this child, whose PID has not been reaped.
        assert_eq!(
            unsafe { libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM) },
            0
        );
    }

    fn wait_success(mut self) {
        wait_until(|| {
            self.0.try_wait().unwrap().is_some_and(|exit| {
                assert!(exit.success(), "daemon exited with {exit}");
                true
            })
        });
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !done() {
        assert!(Instant::now() < deadline, "runtime condition timed out");
        std::thread::sleep(Duration::from_millis(25));
    }
}

struct Fixture {
    tmp: TempDir,
    local: PathBuf,
    other: PathBuf,
    remote: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let local = tmp.path().join("local");
        let other = tmp.path().join("other");
        let remote = tmp.path().join("remote.git");
        git(
            tmp.path(),
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                remote.to_str().unwrap(),
            ],
        );
        git(
            tmp.path(),
            &["clone", remote.to_str().unwrap(), local.to_str().unwrap()],
        );
        git(&local, &["config", "user.name", "Fixture"]);
        git(&local, &["config", "user.email", "fixture@example.invalid"]);
        fs::write(local.join("shared"), "base\n").unwrap();
        fs::write(local.join("remove"), "delete\n").unwrap();
        fs::write(local.join(".gitignore"), "ignored\n").unwrap();
        git(&local, &["add", "."]);
        git(&local, &["commit", "-m", "base"]);
        git(&local, &["push", "-u", "origin", "main"]);
        git(
            tmp.path(),
            &["clone", remote.to_str().unwrap(), other.to_str().unwrap()],
        );
        git(&other, &["config", "user.name", "Fixture"]);
        git(&other, &["config", "user.email", "fixture@example.invalid"]);
        Self {
            tmp,
            local,
            other,
            remote,
        }
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_git-many-manager"));
        isolated(&mut c)
            .arg("--state-dir")
            .arg(self.tmp.path().join("state"));
        c
    }
    fn output(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let o = self.output(args);
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    }
    fn add(&self, extra: &[&str]) {
        let mut args = vec!["add", self.local.to_str().unwrap(), "--interval", "1"];
        args.extend(extra);
        self.ok(&args);
    }
    fn sync(&self) -> String {
        self.ok(&["sync", self.local.to_str().unwrap()])
    }
    fn upstream_change(&self, name: &str, content: &str) {
        fs::write(self.other.join(name), content).unwrap();
        git(&self.other, &["add", "--", name]);
        git(&self.other, &["commit", "-m", "remote change"]);
        git(&self.other, &["push"]);
    }
    fn script(&self) -> PathBuf {
        let tmp = self.tmp.path().join("fixture-agent");
        fs::write(&tmp, "#!/bin/sh\nset -eu\ntest ! -e .git\ntest \"$1\" = --print\nprintf 'merged\\n' > shared\n").unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700)).unwrap();
        tmp
    }

    fn daemon(&self) -> Daemon {
        Daemon(
            self.cmd()
                .arg("daemon")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }
}
#[test]
fn normal_sync_commits_add_edit_delete_and_fetches_without_agent() {
    let f = Fixture::new();
    let absent = f.tmp.path().join("unavailable-agent");
    f.add(&["--agent", "omp", "--agent-bin", absent.to_str().unwrap()]);
    f.upstream_change("remote-file", "remote\n");
    fs::write(f.local.join("shared"), "edited\n").unwrap();
    fs::write(f.local.join("new"), "new\n").unwrap();
    fs::write(f.local.join("ignored"), "ignore\n").unwrap();
    fs::remove_file(f.local.join("remove")).unwrap();
    f.sync();
    assert_eq!(
        git(&f.remote, &["ls-tree", "--name-only", "main"]),
        ".gitignore\nnew\nremote-file\nshared"
    );
    assert_eq!(git(&f.remote, &["show", "main:shared"]), "edited");
    for (rev, subject) in [
        ("main", "git-many-manager: integrate upstream"),
        ("main^1", "git-many-manager: snapshot"),
    ] {
        let message = git(&f.remote, &["show", "-s", "--format=%B", rev]);
        assert_eq!(message.lines().next(), Some(subject));
        let timestamp = message
            .lines()
            .find_map(|line| line.strip_prefix("Sync-Time: "))
            .unwrap();
        assert_eq!(timestamp.len(), 25);
        assert!(chrono::DateTime::parse_from_rfc3339(timestamp).is_ok());
        assert!(
            message
                .contains("\nSync-Trigger: manual\nInterval-Seconds: 1\nConflict-Auto-Push: true")
        );
    }
    assert_eq!(git(&f.local, &["status", "--porcelain"]), "");
    let head = git(&f.local, &["rev-parse", "HEAD"]);
    f.sync();
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), head);
}

#[test]
fn pending_survives_fresh_daemon_and_requires_approval() {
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
    f.upstream_change("shared", "remote\n");
    fs::write(f.local.join("shared"), "local\n").unwrap();
    assert!(f.sync().contains("pending"));
    assert_eq!(git(&f.local, &["show", "HEAD:shared"]), "merged");
    let pending_message = git(&f.local, &["show", "-s", "--format=%B", "HEAD"]);
    assert!(pending_message.ends_with("Conflict-Auto-Push: false"));
    let daemon = f.daemon();
    wait_until(|| {
        fs::read_to_string(f.tmp.path().join("state/operations.jsonl"))
            .is_ok_and(|log| log.contains("repo-1: sync held (pending)"))
    });
    daemon.stop();
    daemon.wait_success();
    assert_eq!(git(&f.remote, &["show", "main:shared"]), "remote");
    assert!(f.ok(&["status"]).contains("pending"));
    f.ok(&["approve", f.local.to_str().unwrap()]);
    assert_eq!(git(&f.remote, &["show", "main:shared"]), "merged");
    assert_eq!(
        git(&f.remote, &["show", "-s", "--format=%B", "main"]),
        pending_message
    );
}

#[test]
fn existing_manual_merge_is_not_consumed_by_the_daemon() {
    let f = Fixture::new();
    f.add(&[]);
    f.upstream_change("shared", "remote\n");
    fs::write(f.local.join("shared"), "local\n").unwrap();
    git(&f.local, &["add", "shared"]);
    git(&f.local, &["commit", "-m", "local"]);
    git(&f.local, &["fetch"]);
    let out = isolated(&mut Command::new("git"))
        .current_dir(&f.local)
        .args(["merge", "origin/main"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        !f.output(&["sync", f.local.to_str().unwrap()])
            .status
            .success()
    );
    assert!(f.local.join(".git/MERGE_HEAD").exists());
    assert_eq!(git(&f.remote, &["show", "main:shared"]), "remote");
}

#[test]
fn scheduler_advances_a_healthy_repo_while_an_agent_is_busy() {
    let slow = Fixture::new();
    let healthy = Fixture::new();
    let script = slow.tmp.path().join("slow-agent");
    fs::write(&script, "#!/bin/sh\nbase=${0%/*}\ntouch \"$base/started\"\nfor i in $(seq 1 240); do\n  [ ! -f \"$base/release\" ] || exit 3\n  sleep 0.1\ndone\nexit 4\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    slow.add(&["--agent", "omp", "--agent-bin", script.to_str().unwrap()]);
    slow.ok(&["add", healthy.local.to_str().unwrap(), "--interval", "1"]);
    slow.upstream_change("shared", "remote competing edit\n");
    fs::write(slow.local.join("shared"), "local competing edit\n").unwrap();
    fs::write(healthy.local.join("healthy"), "hello\n").unwrap();
    let daemon = slow.daemon();
    wait_until(|| {
        slow.tmp.path().join("started").is_file()
            && git(&healthy.remote, &["ls-tree", "--name-only", "main"])
                .lines()
                .any(|x| x == "healthy")
    });
    assert!(
        slow.ok(&["status", "--json"])
            .contains("interrupted_integration")
    );
    let competing = slow.output(&["sync", slow.local.to_str().unwrap()]);
    assert!(!competing.status.success());
    assert!(String::from_utf8_lossy(&competing.stderr).contains("repository is busy"));
    daemon.stop();
    fs::write(slow.tmp.path().join("release"), "").unwrap();
    daemon.wait_success();
    assert!(
        slow.ok(&["status", "--json"])
            .contains("\"state\": \"blocked\"")
    );
    assert_eq!(
        git(&slow.remote, &["show", "main:shared"]),
        "remote competing edit"
    );
}

#[test]
fn rejects_a_retargeted_remote_before_touching_local_changes() {
    let f = Fixture::new();
    let elsewhere = Fixture::new();
    f.add(&[]);
    git(
        &f.local,
        &[
            "remote",
            "set-url",
            "origin",
            elsewhere.remote.to_str().unwrap(),
        ],
    );
    fs::write(f.local.join("new"), "do not send\n").unwrap();
    assert!(
        !f.output(&["sync", f.local.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(git(&f.local, &["status", "--porcelain"]), "?? new");
    assert!(
        !git(&elsewhere.remote, &["ls-tree", "--name-only", "main"])
            .lines()
            .any(|x| x == "new")
    );
}

#[test]
fn rejecting_pre_commit_hook_prevents_push() {
    let f = Fixture::new();
    f.add(&[]);
    let hooks = f.tmp.path().join("hooks");
    fs::create_dir(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    fs::write(&hook, "#!/bin/sh\nexit 4\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    git(
        &f.local,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    let old = git(&f.remote, &["rev-parse", "main"]);
    fs::write(f.local.join("shared"), "rejected by hook\n").unwrap();
    let output = f.output(&["sync", f.local.to_str().unwrap()]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("commit snapshot"));
    assert_eq!(git(&f.remote, &["rev-parse", "main"]), old);
    assert_eq!(git(&f.local, &["rev-parse", "HEAD"]), old);
    assert_eq!(
        git(&f.local, &["diff", "--cached", "--name-only"]),
        "shared"
    );
    assert_eq!(
        fs::read_to_string(f.local.join("shared")).unwrap(),
        "rejected by hook\n"
    );
}

#[test]
#[ignore = "requires a configured model provider; uses synthetic conflict contents"]
fn native_agent_resolves_a_synthetic_conflict() {
    let kind = std::env::var("GMM_LIVE_AGENT").expect("set GMM_LIVE_AGENT to hermes or omp");
    let f = Fixture::new();
    f.add(&["--agent", &kind]);
    f.upstream_change("shared", "Keep the remote entry: PEAR\n");
    fs::write(f.local.join("shared"), "Keep the local entry: APPLE\n").unwrap();
    assert!(f.sync().contains("conflict_resolved"));
    let merged = git(&f.remote, &["show", "main:shared"]);
    assert!(
        merged.contains("PEAR") && merged.contains("APPLE"),
        "{merged}"
    );
}
