use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

fn path_str(path: &Path) -> &str {
    path.to_str().unwrap()
}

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

fn checked(output: Output, args: &[&str]) -> String {
    assert!(
        output.status.success(),
        "{args:?}: {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = isolated(&mut Command::new("git"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    checked(output, args)
}

fn identity(repo: &Path) {
    git(repo, &["config", "user.name", "Fixture"]);
    git(repo, &["config", "user.email", "fixture@example.invalid"]);
}

fn clone_into(remote: &Path, repo: &Path) {
    git(
        remote.parent().unwrap(),
        &["clone", "--", path_str(remote), path_str(repo)],
    );
    identity(repo);
}

fn add_submodule(repo: &Path, name: &str, remote: &Path) {
    git(
        repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--",
            path_str(remote),
            name,
        ],
    );
}

fn seed(remote: &Path, repo: &Path, child: Option<(&str, &Path)>) {
    git(
        remote.parent().unwrap(),
        &["init", "--bare", "--initial-branch=main", path_str(remote)],
    );
    clone_into(remote, repo);
    fs::write(repo.join("base"), "base\n").unwrap();
    if let Some((name, remote)) = child {
        add_submodule(repo, name, remote);
    }
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-m", "base"]);
    git(repo, &["push", "-u", "origin", "main"]);
}

fn tip(repo: &Path, reference: &str) -> String {
    git(repo, &["rev-parse", reference])
}

fn assert_gitlink(repo: &Path, tree: &str, name: &str, commit: &str) {
    assert_eq!(
        git(repo, &["ls-tree", tree, "--", name]),
        format!("160000 commit {commit}\t{name}"),
    );
}

struct Fixture {
    tmp: TempDir,
    root: PathBuf,
    mid: PathBuf,
    leaf: PathBuf,
    root_remote: PathBuf,
    mid_remote: PathBuf,
    leaf_remote: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        let mid = root.join("mid");
        let leaf = mid.join("leaf");
        let root_remote = base.join("root.git");
        let mid_remote = base.join("mid.git");
        let leaf_remote = base.join("leaf.git");
        seed(&leaf_remote, &base.join("leaf-seed"), None);
        seed(
            &mid_remote,
            &base.join("mid-seed"),
            Some(("leaf", &leaf_remote)),
        );
        seed(&root_remote, &root, Some(("mid", &mid_remote)));
        identity(&mid);
        git(
            &mid,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "update",
                "--init",
                "--",
                "leaf",
            ],
        );
        git(&leaf, &["switch", "-C", "main"]);
        git(&leaf, &["branch", "--set-upstream-to=origin/main", "main"]);
        identity(&leaf);
        Self {
            tmp,
            root,
            mid,
            leaf,
            root_remote,
            mid_remote,
            leaf_remote,
        }
    }

    fn cli(&self, args: &[&str]) -> Output {
        isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
            .arg("--state-dir")
            .arg(self.tmp.path().join("state"))
            .args(args)
            .output()
            .unwrap()
    }

    fn add_args(&self) -> [&str; 4] {
        ["add", path_str(&self.root), "--interval", "1"]
    }

    fn register(&self) {
        let args = self.add_args();
        checked(self.cli(&args), &args);
    }

    fn sync(&self) {
        let args = ["sync", path_str(&self.root)];
        checked(self.cli(&args), &args);
    }

    fn status(&self) -> Vec<Value> {
        let args = ["status", "--json"];
        serde_json::from_str(&checked(self.cli(&args), &args)).unwrap()
    }

    fn assert_sync_refused(&self) {
        let output = self.cli(&["sync", path_str(&self.root)]);
        assert!(
            !output.status.success() || self.status()[0]["state"] == "blocked",
            "sync did not reject or block: {}",
            String::from_utf8_lossy(&output.stdout),
        );
    }

    fn remote_tips(&self) -> [String; 3] {
        [&self.root_remote, &self.mid_remote, &self.leaf_remote]
            .map(|repo| tip(repo, "refs/heads/main"))
    }

    fn assert_parents_unchanged(&self, root: &str, mid: &str) {
        for (repo, before) in [(&self.root, root), (&self.mid, mid)] {
            assert_eq!(tip(repo, "HEAD"), before, "{}", repo.display());
            assert_eq!(
                git(repo, &["diff", "--cached", "--name-only"]),
                "",
                "{} index changed",
                repo.display(),
            );
        }
    }
}

mod detach;
mod reconcile;
mod recovery_extra;
mod recovery_quality;
#[path = "submodules/sync.rs"]
mod sync;
mod sync_part2;
mod sync_part3;
#[path = "submodules/validation.rs"]
mod validation;
