use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

pub(super) fn isolated(command: &mut Command) -> &mut Command {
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

pub(super) fn git(root: &Path, args: &[&str]) -> String {
    let out = isolated(Command::new("git").current_dir(root))
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}

pub(super) struct Fixture {
    pub(super) tmp: TempDir,
    pub(super) local: PathBuf,
    pub(super) other: PathBuf,
    pub(super) remote: PathBuf,
    pub(super) base: String,
}

impl Fixture {
    pub(super) fn new() -> Self {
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
        for (key, value) in [
            ("user.name", "Tracking fixture"),
            ("user.email", "tracking@example.invalid"),
        ] {
            git(&local, &["config", key, value]);
        }
        let mut f = Self {
            tmp,
            local,
            other,
            remote,
            base: String::new(),
        };
        f.base = f.commit(&f.local, "base");
        git(&f.local, &["push", "-u", "origin", "main"]);
        git(
            f.tmp.path(),
            &[
                "clone",
                f.remote.to_str().unwrap(),
                f.other.to_str().unwrap(),
            ],
        );
        for (key, value) in [
            ("user.name", "Tracking fixture"),
            ("user.email", "tracking@example.invalid"),
        ] {
            git(&f.other, &["config", key, value]);
        }
        // Sentinels prove the narrow operation does not update unrelated refs.
        for reference in [
            "refs/remotes/origin/other",
            "refs/heads/other",
            "refs/tags/keep",
        ] {
            git(&f.local, &["update-ref", reference, &f.base]);
        }
        git(&f.remote, &["update-ref", "refs/heads/other", &f.base]);
        f
    }

    pub(super) fn commit(&self, root: &Path, content: &str) -> String {
        assert!(
            root.starts_with(self.tmp.path()),
            "fixture writes must stay inside the temp root"
        );
        fs::write(root.join("file"), content).unwrap();
        git(root, &["add", "file"]);
        git(root, &["commit", "-m", content]);
        git(root, &["rev-parse", "HEAD"])
    }

    pub(super) fn run(&self, args: &[&str]) -> Output {
        isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
            .arg("--state-dir")
            .arg(self.tmp.path().join("state"))
            .args(args)
            .output()
            .unwrap()
    }

    pub(super) fn add(&self) {
        let out = self.run(&["add", self.local.to_str().unwrap(), "--interval", "1"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    pub(super) fn sync(&self) -> Output {
        self.run(&["sync", self.local.to_str().unwrap()])
    }

    pub(super) fn success(&self) {
        let out = self.sync();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    pub(super) fn specs(&self, specs: &[&str]) {
        git(
            &self.local,
            &["config", "--unset-all", "remote.origin.fetch"],
        );
        for spec in specs {
            git(
                &self.local,
                &["config", "--add", "remote.origin.fetch", spec],
            );
        }
    }

    pub(super) fn incoming(&self) -> String {
        let incoming = self.commit(&self.other, "incoming");
        git(&self.other, &["push", "origin", "main"]);
        // These remote refs must not be fetched by synchronization.
        git(&self.remote, &["update-ref", "refs/heads/other", &incoming]);
        git(
            &self.remote,
            &["update-ref", "refs/tags/new-tag", &incoming],
        );
        incoming
    }

    pub(super) fn unchanged(&self) {
        for reference in [
            "refs/remotes/origin/other",
            "refs/heads/other",
            "refs/tags/keep",
        ] {
            assert_eq!(git(&self.local, &["rev-parse", reference]), self.base);
        }
        assert_eq!(git(&self.local, &["tag", "--list"]), "keep");
    }
}
