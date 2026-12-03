use super::*;
use std::{cell::Cell, os::unix::fs::PermissionsExt, process::Command};

fn command(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}
fn ok(root: &Path, args: &[&str]) {
    let out = command(root, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn resolves_actual_rebase_and_rejects_lost_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    ok(root, &["init", "-q"]);
    ok(root, &["config", "user.name", "Test"]);
    ok(root, &["config", "user.email", "test@example.com"]);
    fs::write(root.join("file"), "base\n").unwrap();
    ok(root, &["add", "file"]);
    ok(root, &["commit", "-qm", "base"]);
    ok(root, &["checkout", "-qb", "topic"]);
    fs::write(root.join("file"), "topic\n").unwrap();
    ok(root, &["commit", "-qam", "topic"]);
    ok(root, &["checkout", "-qb", "upstream", "HEAD^"]);
    fs::write(root.join("file"), "upstream\n").unwrap();
    ok(root, &["commit", "-qam", "upstream"]);
    ok(root, &["checkout", "-q", "topic"]);
    assert!(!command(root, &["rebase", "upstream"]).status.success());
    let index = unmerged(root).unwrap();
    assert!(!index.is_empty());
    let agent = root.join("agent.sh");
    fs::write(&agent, "#!/bin/sh\nprintf 'resolved\\n' > file\n").unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
    let target = serde_json::from_value(serde_json::json!({"root": root, "branch":"refs/heads/topic", "remote":"origin", "upstream":"refs/heads/main", "endpoints":""})).unwrap();
    let repo = Repo {
        id: 1,
        path: root.into(),
        target,
        modules: vec![],
        schemas: Default::default(),
        interval: 1,
        agent: Some("omp".into()),
        agent_bin: Some(agent),
        auto_push: false,
        webhook_env: None,
    };
    let calls = Cell::new(0);
    let error = resolve_rebase_conflicts(&repo, root, &index, "current", "incoming", || {
        calls.set(calls.get() + 1);
        if calls.get() == 2 {
            Err("ownership lost".into())
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error, "ownership lost");
    assert_eq!(unmerged(root).unwrap(), index);
    assert!(
        fs::read_to_string(root.join("file"))
            .unwrap()
            .contains("<<<<<<<")
    );
    calls.set(0);
    resolve_rebase_conflicts(&repo, root, &index, "current", "incoming", || {
        calls.set(calls.get() + 1);
        Ok(())
    })
    .unwrap();
    assert_eq!(calls.get(), 2);
    assert!(unmerged(root).unwrap().is_empty());
    assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "resolved\n");
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_EDITOR", "true")
        .args(["rebase", "--continue"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
