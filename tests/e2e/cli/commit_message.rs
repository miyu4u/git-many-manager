use super::*;
use serde_json::{Value, json};
use test_case::test_case;

fn configure(f: &Fixture, tail: &str) -> PathBuf {
    configure_message(f.tmp.path(), tail, &["public.txt"])
}

pub(crate) fn configure_message(base: &Path, tail: &str, public_paths: &[&str]) -> PathBuf {
    let exe = base.join("message-python");
    let profile = base.join("message-profile");
    fs::create_dir(&profile).unwrap();
    fs::write(
        &exe,
        format!(
            r#"#!/bin/sh
set -eu
test "$(pwd -P)" = "$(cd "$HOME" && pwd -P)"
test "$6" = openai-codex
test "$7" = gpt-6-luna
test "$8" = low
case "${{GMM_PRIVATE_CANARY:-}}" in '') ;; *) exit 9 ;; esac
cat >> "$HERMES_HOME/calls"
printf '\n' >> "$HERMES_HOME/calls"
{tail}
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        base.join("state/config.json"),
        json!({"commit_message":{
            "harness":"hermes", "model":"gpt-6-luna:low", "python":exe,
            "hermes_install":base, "hermes_home":profile, "timeout_secs":2,
            "public_paths":{"1":public_paths}
        }})
        .to_string(),
    )
    .unwrap();
    profile.join("calls")
}

pub(crate) fn read_calls(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

pub(crate) const REPLY: &str =
    r#"printf '%s\n' '{"title":"Generated fixture","body":"Updated the change set."}'"#;

#[test_case((); "루트 스냅샷과 병합은 승인된 경로와 통계로 요약하고 무변경과 fast-forward에는 호출하지 않는다")]
fn generated_commit_paths(_: ()) {
    let f = Fixture::new();
    f.add(&[]);
    let calls = configure(&f, REPLY);
    f.upstream_change("first-remote", "fast forward\n");
    f.sync();
    assert!(!calls.exists());
    f.upstream_change("next-remote", "diverged\n");
    fs::write(f.local.join("public.txt"), "data canary AAA\n").unwrap();
    fs::write(f.local.join("secrets.dat"), "data canary BBB\n").unwrap();
    f.sync();
    let rows = read_calls(&calls);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["kind"], "snapshot");
    assert_eq!(rows[0]["changes"]["public_paths"], json!(["public.txt"]));
    assert_eq!(rows[0]["changes"]["added"], 2);
    assert_eq!(rows[1]["kind"], "merge");
    assert_eq!(rows[1]["changes"]["public_paths"], json!([]));
    assert!(!fs::read_to_string(&calls).unwrap().contains("canary"));
    for oid in ["main", "main^1"] {
        let message = git(&f.remote, &["show", "-s", "--format=%B", oid]);
        for segment in [
            "Generated fixture\n\nUpdated the change set.",
            "Sync-Time:",
            "Sync-Trigger: manual",
            "Recovery-Token:",
        ] {
            assert!(message.contains(segment), "{message}");
        }
    }
    f.sync();
    assert_eq!(read_calls(&calls).len(), 2);
}

#[test_case("exit 6", "authentication"; "인증 실패에는 기존 제목과 분류 진단을 기록한다")]
#[test_case("printf 'nonsense'", "format"; "형식 오류에는 기존 제목과 분류 진단을 기록한다")]
#[test_case("exit 0", "empty"; "빈 응답에는 기존 제목과 분류 진단을 기록한다")]
#[test_case("yes x", "output_limit"; "응답 상한을 넘긴 프로세스를 회수하고 기존 제목을 기록한다")]
#[test_case("sleep 30", "timeout"; "시간 초과에는 프로세스를 종료하고 기존 제목으로 진행한다")]
fn failures_use_fixed_message(tail: &str, kind: &str) {
    let f = Fixture::new();
    f.add(&[]);
    configure(&f, tail);
    fs::write(f.local.join("public.txt"), "change\n").unwrap();
    f.sync();
    assert_eq!(
        git(&f.remote, &["show", "-s", "--format=%s", "main"]),
        "git-many-manager: snapshot"
    );
    let log = fs::read_to_string(f.tmp.path().join("state/operations.jsonl")).unwrap();
    assert!(
        log.contains(&format!(
            "commit-message repo=1 stage=snapshot fallback={kind}"
        )),
        "{log}"
    );
    assert!(!log.contains("nonsense"));
}

#[test_case((); "커밋 훅이 제목을 변경하면 재시작 이후에도 증거가 게시를 막는다")]
fn hook_mismatch_is_held(_: ()) {
    let f = Fixture::new();
    f.add(&[]);
    configure(&f, REPLY);
    let before = reconcile::tip(&f.remote);
    let hook = f.local.join(".git/hooks/commit-msg");
    fs::write(&hook, "#!/bin/sh\nprintf 'Hook changed\\n' > \"$1\"\n").unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(f.local.join("public.txt"), "change\n").unwrap();
    let path = f.local.to_str().unwrap();
    let output = f.output(&["sync", path]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("automatic publication held"));
    assert_eq!(
        git(&f.local, &["show", "-s", "--format=%s", "HEAD"]),
        "Hook changed"
    );
    assert!(!f.output(&["resume", path]).status.success());
    assert_eq!(reconcile::tip(&f.remote), before);
}

#[test_case((); "메시지 생성 중 인덱스가 바뀌면 로컬 HEAD와 원격을 보존한다")]
fn changed_index_aborts_commit(_: ()) {
    let f = Fixture::new();
    f.add(&[]);
    let path = f.local.to_str().unwrap();
    let shell_path = path.replace('\'', "'\\''");
    let tail = format!(
        "printf 'external change\\n' > '{shell_path}/drift.txt'\n/usr/bin/git -C '{shell_path}' add -- drift.txt\n{REPLY}"
    );
    let calls = configure(&f, &tail);
    let before = reconcile::tip(&f.remote);
    fs::write(f.local.join("public.txt"), "change\n").unwrap();
    let output = f.output(&["sync", path]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("commit candidate: index changed"));
    assert_eq!(read_calls(&calls).len(), 1);
    assert_eq!(reconcile::tip(&f.local), before);
    assert_eq!(reconcile::tip(&f.remote), before);
}

#[test_case((); "충돌 해결 에이전트와 메시지 하네스를 따로 호출하고 승인 전 원격을 유지한다")]
fn generated_conflict_waits_for_approval(_: ()) {
    let f = Fixture::new();
    let script = f.script();
    f.add(&[
        "--agent",
        "omp",
        "--agent-bin",
        script.to_str().unwrap(),
        "--auto-push",
        "false",
    ]);
    let calls = configure(&f, REPLY);
    f.upstream_change("shared", "remote\n");
    fs::write(f.local.join("shared"), "local\n").unwrap();
    let upstream = reconcile::tip(&f.remote);
    assert!(f.sync().contains("pending"));
    let candidate = reconcile::tip(&f.local);
    reconcile::assert_pending(&f, &candidate);
    assert_eq!(reconcile::tip(&f.remote), upstream);
    let rows = read_calls(&calls);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["kind"], "snapshot");
    assert_eq!(rows[1]["kind"], "conflict-merge");
    let result = git(&f.local, &["show", "-s", "--format=%B", "HEAD"]);
    assert!(result.contains("Generated fixture"));
    assert!(result.contains("Conflict-Auto-Push: false"));
    f.ok(&["approve", f.local.to_str().unwrap()]);
    assert_eq!(reconcile::tip(&f.remote), candidate);
}

#[test_case((); "재통합 생성 메시지를 저장한 커밋은 새 승인까지 원격을 유지한다")]
fn generated_reconciliation(_: ()) {
    let f = reconcile::pending();
    let calls = configure(&f, REPLY);
    f.upstream_change("later", "remote\n");
    let upstream = reconcile::tip(&f.remote);
    let path = f.local.to_str().unwrap();
    f.ok(&["reconcile", path]);
    let candidate = reconcile::tip(&f.local);
    reconcile::assert_pending(&f, &candidate);
    assert_eq!(reconcile::tip(&f.remote), upstream);
    assert_eq!(read_calls(&calls)[0]["kind"], "reconcile");
    assert_eq!(
        git(&f.local, &["show", "-s", "--format=%s", "HEAD"]),
        "Generated fixture"
    );
    f.ok(&["approve", path]);
    assert_eq!(reconcile::tip(&f.remote), candidate);
}
