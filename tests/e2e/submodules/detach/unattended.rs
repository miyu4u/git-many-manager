use super::*;

#[test]
fn sync_repairs_detached_local_commit() {
    let f = Fixture::new();
    let commit = detached_commit(&f);
    f.register();
    f.sync();
    assert_eq!(git(&f.leaf, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(tip(&f.leaf, "HEAD"), commit);
    assert_eq!(f.remote_tips()[2], commit);
}

#[test]
fn sync_preserves_clean_pinned_detached_submodule() {
    let f = Fixture::new();
    git(&f.leaf, &["switch", "--detach"]);
    let commit = tip(&f.leaf, "HEAD");
    f.register();
    f.sync();
    assert_detached(&f, &commit);
}

#[test]
fn sync_integrates_divergent_detached_history() {
    let f = Fixture::new();
    let local = detached_commit(&f);
    f.register();
    let peer = f.tmp.path().join("unattended-peer");
    clone_into(&f.leaf_remote, &peer);
    fs::write(peer.join("incoming"), "remote work\n").unwrap();
    git(&peer, &["add", "incoming"]);
    git(&peer, &["commit", "-m", "remote work"]);
    git(&peer, &["push"]);
    let incoming = tip(&peer, "HEAD");
    f.sync();
    let head = tip(&f.leaf, "HEAD");
    assert_eq!(tip(&f.leaf, &format!("{head}^1")), local);
    assert_eq!(tip(&f.leaf, &format!("{head}^2")), incoming);
}
