use super::*;
use serde_json::json;

#[test]
fn text_and_json_show_order_all_states_and_null_pending_fields() {
    let fixtures = [
        Fixture::new(),
        Fixture::new(),
        Fixture::new(),
        Fixture::new(),
    ];
    let f = &fixtures[0];
    for fixture in &fixtures {
        f.ok(&["add", fixture.local.to_str().unwrap(), "--interval", "1"]);
    }
    let commit = git(&fixtures[3].local, &["rev-parse", "HEAD"]);
    for (id, hold, last) in [
        (2, json!({"state":"blocked"}), json!("failed")),
        (3, json!({"state":"integrating"}), json!(null)),
        (
            4,
            json!({"state":"pending", "commit":commit, "module":null}),
            json!("pending"),
        ),
    ] {
        fs::write(
            f.tmp.path().join(format!("state/repo-{id}.json")),
            serde_json::to_vec(&json!({"hold":hold,"last":last})).unwrap(),
        )
        .unwrap();
    }
    let rows: serde_json::Value = serde_json::from_str(&f.ok(&["status", "--json"])).unwrap();
    let states = ["ready", "blocked", "interrupted_integration", "pending"];
    let lasts = [json!(null), json!("failed"), json!(null), json!("pending")];
    let mut text = String::new();
    for (i, fixture) in fixtures.iter().enumerate() {
        let path = fixture.local.canonicalize().unwrap();
        assert_eq!(
            rows[i],
            json!({
                "id":format!("repo-{}", i+1), "path":path, "interval":1,
                "agent":null, "auto_push":true, "state":states[i], "last":lasts[i],
                "pending_commit":if i == 3 { json!(commit) } else { json!(null) },
                "pending_module":null, "submodules":0
            })
        );
        text.push_str(&format!(
            "repo-{}\t{}\t1s\t{}\t{}\n",
            i + 1,
            states[i],
            path.display(),
            lasts[i].as_str().unwrap_or("-")
        ));
    }
    assert_eq!(f.ok(&["status"]), text);
}
