use super::*;
use test_case::test_case;

#[test_case((); "기록된 자식 커밋과 원격을 재통합하고 부모의 gitlink를 갱신한다")]
fn reconciles_child_before_parent_publication(_: ()) {
    let f = Fixture::new();
    f.register();
    let state = f.tmp.path().join("state");
    let registry: Value =
        serde_json::from_slice(&fs::read(state.join("registry.json")).unwrap()).unwrap();
    let leaf_target = registry["repos"][0]["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|module| module["path"] == "mid/leaf")
        .unwrap()["target"]
        .clone();
    git(&f.leaf, &["commit", "--allow-empty", "-m", "local"]);
    let local = tip(&f.leaf, "HEAD");
    let peer = f.tmp.path().join("peer");
    clone_into(&f.leaf_remote, &peer);
    git(&peer, &["commit", "--allow-empty", "-m", "upstream"]);
    git(&peer, &["push"]);
    let incoming = tip(&peer, "HEAD");
    let record = serde_json::json!({"hold": {"state":"pending", "commit":local, "module":"mid/leaf", "target":leaf_target}});
    fs::write(
        state.join("repo-1.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    f.sync();
    let [root, mid, leaf] = f.remote_tips();
    assert_eq!(tip(&f.leaf_remote, "main^1"), local);
    assert_eq!(tip(&f.leaf_remote, "main^2"), incoming);
    assert_gitlink(&f.mid_remote, &mid, "leaf", &leaf);
    assert_gitlink(&f.root_remote, &root, "mid", &mid);
}
