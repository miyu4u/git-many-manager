use std::{fs, path::Path, process::Command};

pub(super) fn assert_one_replacement(command: &mut Command, trace: &Path) {
    let output = command
        .env("GMM_TEST_STATE_IO_TRACE", trace)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let trace = fs::read_to_string(trace).unwrap();
    let events: Vec<_> = trace.lines().collect();
    let counts = ["replace", "file-sync", "directory-sync"]
        .map(|event| events.iter().filter(|&&item| item == event).count());
    assert_eq!(counts, [1, 1, 1], "replace, file-sync, directory-sync");
    assert_eq!(events, ["file-sync", "replace", "directory-sync"]);
}
