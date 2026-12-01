use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

pub struct Fixture {
    pub tmp: TempDir,
    pub home: PathBuf,
    pub state: PathBuf,
    pub repo: PathBuf,
}

impl Fixture {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let state = tmp.path().join("state");
        let repo = tmp.path().join("repo");
        fs::create_dir(&home).unwrap();
        Self {
            tmp,
            home,
            state,
            repo,
        }
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-many-manager"));
        cmd.env("HOME", &self.home)
            .env("XDG_STATE_HOME", self.tmp.path().join("xdg"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("DISCORD_WEBHOOK_URL");
        cmd
    }

    pub fn explicit(&self) -> Command {
        let mut cmd = self.command();
        cmd.arg("--state-dir").arg(&self.state);
        cmd
    }

    pub fn ok(&self, args: &[&str]) -> Output {
        let output = self.explicit().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    pub fn git(&self, dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(dir)
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    pub fn init_repo(&self) {
        let root = self.tmp.path();
        let remote = root.join("remote.git");
        self.git(
            root,
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                remote.to_str().unwrap(),
            ],
        );
        self.git(
            root,
            &[
                "clone",
                remote.to_str().unwrap(),
                self.repo.to_str().unwrap(),
            ],
        );
        self.git(&self.repo, &["config", "user.name", "Fixture"]);
        self.git(
            &self.repo,
            &["config", "user.email", "fixture@example.invalid"],
        );
        fs::write(self.repo.join("file"), "initial\n").unwrap();
        self.git(&self.repo, &["add", "."]);
        self.git(&self.repo, &["commit", "-m", "initial"]);
        self.git(&self.repo, &["push", "-u", "origin", "main"]);
    }

    pub fn add(&self, interval: &str) {
        self.ok(&["add", self.repo.to_str().unwrap(), "--interval", interval]);
    }

    pub fn immediate_scheduler(&self) {
        fs::create_dir_all(&self.state).unwrap();
        fs::write(
            self.state.join("config.json"),
            r#"{"scheduler":{"initial_spread_secs":0,"jitter_enabled":false}}"#,
        )
        .unwrap();
    }

    pub fn daemon(&self, name: &str) -> Guard {
        Guard(
            self.explicit()
                .arg(name)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    pub fn remote_file(&self, name: &str) -> Option<String> {
        self.remote_show(&[&format!("main:{name}")])
    }

    pub fn remote_commit_message(&self) -> String {
        self.remote_show(&["-s", "--format=%B", "main"]).unwrap()
    }

    fn remote_show(&self, args: &[&str]) -> Option<String> {
        let output = Command::new("git")
            .current_dir(self.tmp.path().join("remote.git"))
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .arg("show")
            .args(args)
            .output()
            .unwrap();
        output
            .status
            .success()
            .then(|| String::from_utf8(output.stdout).unwrap())
    }
}

pub struct Guard(pub Child);
impl Guard {
    pub fn terminate(mut self) {
        // SAFETY: The un-reaped, live child PID is owned by this guard.
        assert_eq!(
            unsafe { libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM) },
            0
        );
        let mut exit = None;
        wait_for(|| {
            exit = self.0.try_wait().unwrap();
            exit.is_some()
        });
        assert!(exit.unwrap().success());
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn wait_for(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !predicate() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for runtime condition"
        );
        thread::sleep(Duration::from_millis(25));
    }
}
