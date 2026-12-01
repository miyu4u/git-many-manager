use super::*;
use test_case::test_case;

#[test_case((); "명시적으로 공개한 경로만 넘기고 숫자와 바이너리 변경을 집계한다")]
fn data_boundary(_: ()) {
    let data = parse(
        b":100644 100644 a b M\0docs/guide.md\0:100644 100644 a b R100\0private-old\0private-new\0:160000 160000 a b M\0secrets/.env\0",
        b"3\t1\tdocs/guide.md\0-\t-\t\0private-old\0private-new\0",
        &["docs/guide.md".into(), "secrets/.env".into()],
    )
    .unwrap();
    assert_eq!(data.modified, 2);
    assert_eq!(data.renamed, 1);
    assert_eq!(data.binary, 1);
    assert_eq!(data.gitlinks, 1);
    assert_eq!(data.inserted, 3);
    assert_eq!(data.deleted_lines, 1);
    assert_eq!(data.public_paths, ["docs/guide.md"]);
    let wire = serde_json::to_string(&data).unwrap();
    for private in ["private-old", "private-new", "secrets", ".env"] {
        assert!(!wire.contains(private));
    }
}

#[test_case((); "잘린 이름과 알 수 없는 변경 타입을 거부한다")]
fn malformed(_: ()) {
    assert!(parse(b":100644 100644 a b R100\0old\0", b"", &[]).is_err());
    assert!(parse(b":100644 100644 a b U\0path\0", b"", &[]).is_err());
    assert!(parse(b"", b"1\t1\t\0old\0", &[]).is_err());
}

#[test_case((); "대형 Git 변경은 집계 출력 한도에서 중단한다")]
fn large_diff_uses_summary_limit(_: ()) {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let run = |args: &[&str], input: &[u8]| {
        let mut child = Command::new("git")
            .args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"], b"");
    let blob = run(&["hash-object", "-w", "--stdin"], b"fixture\n");
    let empty = run(&["mktree"], b"");
    let mut entries = Vec::new();
    for index in 0..8_000 {
        writeln!(
            entries,
            "100644 blob {blob}\t{index:08}-{}",
            "a".repeat(140)
        )
        .unwrap();
    }
    let large = run(&["mktree"], &entries);
    assert_eq!(
        summarize_commit(root, &empty, &large, "snapshot", &[]),
        Err("summary_limit")
    );
}
