use super::*;
mod automation;
mod race;
mod unattended;

fn detached_commit(f: &Fixture) -> String {
    git(&f.leaf, &["switch", "--detach"]);
    git(&f.leaf, &["commit", "--allow-empty", "-m", "detached work"]);
    tip(&f.leaf, "HEAD")
}

fn assert_detached(f: &Fixture, head: &str) {
    assert_eq!(tip(&f.leaf, "HEAD"), head);
    assert!(
        !isolated(&mut Command::new("git"))
            .current_dir(&f.leaf)
            .args(["symbolic-ref", "-q", "HEAD"])
            .output()
            .unwrap()
            .status
            .success()
    );
}
