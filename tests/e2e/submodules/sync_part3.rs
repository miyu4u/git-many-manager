use super::*;
use test_case::test_case;

#[test_case((); "충돌 해결 뒤 자식 커밋을 게시하고 두 조상의 gitlink를 전파한다")]
fn leaf_conflict_is_published_before_parents(_: ()) {
    let f = Fixture::new();
    let agent = f.tmp.path().join("resolver");
    fs::write(
        &agent,
        "#!/bin/sh
printf 'resolved\n' > base
",
    )
    .unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    let mut args = f.add_args().to_vec();
    args.extend(["--agent", "omp", "--agent-bin", path_str(&agent)]);
    checked(f.cli(&args), &args);
    let peer = f.tmp.path().join("peer");
    clone_into(&f.leaf_remote, &peer);
    fs::write(peer.join("base"), "upstream\n").unwrap();
    git(&peer, &["commit", "-am", "upstream"]);
    git(&peer, &["push"]);
    fs::write(f.leaf.join("base"), "local\n").unwrap();
    f.sync();
    let [root, mid, leaf] = f.remote_tips();
    assert_eq!(git(&f.leaf_remote, &["show", "main:base"]), "resolved");
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
}
