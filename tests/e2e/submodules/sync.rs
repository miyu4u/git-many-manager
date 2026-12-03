use super::*;

#[test]
fn leaf_legacy_and_corrupt_holds_never_publish_or_change_parent_gitlinks() {
    for kind in ["integrating", "blocked", "corrupt", "invalid_module"] {
        let f = Fixture::new();
        f.register();
        let before = f.remote_tips();
        git(
            &f.leaf,
            &["commit", "--allow-empty", "-m", "unapproved leaf"],
        );
        let head = tip(&f.leaf, "HEAD");
        let state = f.tmp.path().join("state/repo-1.json");
        let content = match kind {
            "integrating" => "{\"hold\":{\"state\":\"integrating\"},\"last\":null}".to_string(),
            "blocked" => "{\"hold\":{\"state\":\"blocked\"},\"last\":null}".to_string(),
            "corrupt" => "{".to_string(),
            _ => format!(
                "{{\"hold\":{{\"state\":\"pending\",\"commit\":\"{head}\",\"module\":\"../outside\"}},\"last\":null}}"
            ),
        };
        fs::write(&state, &content).unwrap();
        let output = f.cli(&["sync", path_str(&f.root)]);
        if kind == "corrupt" {
            assert!(!output.status.success(), "{kind} sync");
        }
        assert_eq!(fs::read_to_string(&state).unwrap(), content, "{kind} sync");
        assert_eq!(f.remote_tips(), before, "{kind} sync");
        assert_eq!(tip(&f.leaf, "HEAD"), head);
        f.assert_parents_unchanged(&before[0], &before[1]);
    }
}
