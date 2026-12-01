use super::*;
use test_case::test_case;

#[test_case((); "원자 교체 전후 오류에도 이전 또는 새 상태 전체가 보존된다")]
fn replacement_errors_preserve_old_or_new_complete_state(_: ()) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(Some(dir.path().to_owned())).unwrap();
    for after in [false, true] {
        for (old, new) in [
            ("active", "pending"),
            ("pending", "approved"),
            ("approved", "cleared"),
        ] {
            let previous = serde_json::json!({"state":old,"commit":"abc"});
            let next = serde_json::json!({"state":new,"commit":"abc"});
            store.write("repo-1.json", &previous).unwrap();
            let result = store.write_with("repo-1.json", &next, |replaced| {
                if replaced == after {
                    Err("injected save error".into())
                } else {
                    Ok(())
                }
            });
            assert!(result.is_err());
            let actual: serde_json::Value =
                serde_json::from_slice(&fs::read(dir.path().join("repo-1.json")).unwrap()).unwrap();
            assert_eq!(actual, if after { next } else { previous });
        }
    }
}
