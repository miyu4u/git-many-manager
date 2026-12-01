use super::*;

#[test]
fn commit_created_at_checkout_boundary_is_preserved_and_never_published() {
    let f = Fixture::new();
    detached_commit(&f);
    f.register();
    let approval = preview(&f);
    let before = f.remote_tips();
    let bin = f.tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("git");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
PATH=$ORIGINAL_PATH
export PATH
for arg do
    if [ "$arg" = switch ]; then
        git commit --allow-empty -qm concurrent || exit 1
        git rev-parse HEAD > "$WITNESS" || exit 1
        break
    fi
done
exec git "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::var("PATH").unwrap();
    let witness = f.tmp.path().join("concurrent");
    let attempt = isolated(&mut Command::new(env!("CARGO_BIN_EXE_git-many-manager")))
        .env("PATH", format!("{}:{path}", bin.display()))
        .env("ORIGINAL_PATH", path)
        .env("WITNESS", &witness)
        .arg("--state-dir")
        .arg(f.tmp.path().join("state"))
        .args([
            "recover-detached",
            path_str(&f.root),
            "mid/leaf",
            "--apply",
            &approval,
        ])
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    let concurrent = fs::read_to_string(witness).unwrap();
    let oid = concurrent.trim_end();
    assert_eq!(
        tip(&f.leaf, &format!("refs/git-many-manager/preserved/{oid}")),
        oid
    );
    assert_eq!(
        checked(f.cli(&["sync", path_str(&f.root)]), &["sync"]),
        "recovering_detached"
    );
    assert_eq!(f.remote_tips(), before);
}
