use super::*;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use test_case::test_case;

// 공백이 있는 작업 경로도 Hermes 인자 하나로 전달되는지 확인한다.
#[test_case((); "공백을 포함한 Hermes 작업 경로를 인자 하나로 전달한다")]
fn hermes_passes_the_workspace_as_one_argument(_: ()) {
    let executable = Path::new("/agent bin/hermes");
    let cwd = Path::new("/repo with spaces");
    let command = agent_command("hermes", executable, cwd, CONFLICT_PROMPT, None, false).unwrap();
    let expected = [
        "chat",
        "--oneshot",
        "--quiet",
        "--cli",
        "--in",
        "/repo with spaces",
        "--ignore-rules",
        "-t",
        "file",
        "--max-turns",
        HERMES_MAX_TURNS,
        "-q",
        CONFLICT_PROMPT,
    ]
    .map(OsStr::new);
    assert_eq!(command.get_args().collect::<Vec<_>>().as_slice(), &expected);
    assert_eq!(command.get_program(), executable.as_os_str());
    assert_eq!(command.get_current_dir(), Some(cwd));
}

// OMP의 도구 허용 목록과 세션 비활성화 인자를 확인한다.
#[test_case((); "OMP는 지정된 파일 도구만 사용하고 세션을 끈다")]
fn omp_uses_the_file_tool_allowlist_and_disables_sessions(_: ()) {
    let executable = Path::new("/agent bin/omp");
    let cwd = Path::new("/repo with spaces");
    let command = agent_command("omp", executable, cwd, CONFLICT_PROMPT, None, false).unwrap();
    let expected = [
        "--print",
        "--no-session",
        "--no-context-files",
        "--no-tools",
        "--tools=read,edit,write",
        CONFLICT_PROMPT,
    ]
    .map(OsStr::new);
    assert_eq!(command.get_args().collect::<Vec<_>>().as_slice(), &expected);
    assert_eq!(command.get_program(), executable.as_os_str());
    assert_eq!(command.get_current_dir(), Some(cwd));
}

// 에이전트 자식 환경에서 웹훅과 Hermes 재정의 변수가 제거되는지 확인한다.
#[test_case((); "자식 프로세스에 웹훅 변수를 넘기지 않고 Hermes 재정의 변수도 제거한다")]
fn commands_remove_configured_webhook_and_hermes_override_environment(_: ()) {
    for kind in ["hermes", "omp"] {
        let command = agent_command(
            kind,
            Path::new(kind),
            Path::new("/"),
            "custom prompt",
            Some("TEST_WEBHOOK_SECRET"),
            false,
        )
        .unwrap();
        let envs: Vec<_> = command.get_envs().collect();
        assert!(envs.contains(&(OsStr::new("TEST_WEBHOOK_SECRET"), None)));
        assert!(envs.contains(&(OsStr::new(DISCORD_WEBHOOK_ENV), None)));
        for name in ["HERMES_YOLO_MODE", "HERMES_ACCEPT_HOOKS"] {
            assert_eq!(envs.contains(&(OsStr::new(name), None)), kind == "hermes");
        }
        assert_eq!(command.get_args().last(), Some(OsStr::new("custom prompt")));
    }
}

// 호출 방식에 따른 명령 이름과 상대 실행 경로 처리를 확인한다.
#[test_case((); "호출 방식에 따라 실행 파일 경로를 보존하거나 절대 경로로 바꾼다")]
fn executable_path_resolution_preserves_each_caller_contract(_: ()) {
    let name = Path::new("custom-hermes");
    let adapter = agent_command("hermes", name, Path::new("/"), "", None, true).unwrap();
    assert_eq!(adapter.get_program(), name.as_os_str());
    let production = agent_command("hermes", name, Path::new("/"), "", None, false).unwrap();
    assert_eq!(
        production.get_program(),
        path::absolute(name).unwrap().as_os_str()
    );
    let relative = Path::new("bin/custom-hermes");
    let adapter = agent_command("hermes", relative, Path::new("/"), "", None, true).unwrap();
    assert_eq!(
        adapter.get_program(),
        path::absolute(relative).unwrap().as_os_str()
    );
}

// 실제 실행 경로에서 작업 디렉터리와 기본 프롬프트 전달을 확인한다.
#[test_case((); "Hermes 실행기가 작업 디렉토리에서 기본 프롬프트를 전달한다")]
fn production_hermes_runner_executes_in_workspace_with_production_prompt(_: ()) {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("fake-hermes");
    let workspace = dir.path().join("workspace with spaces");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(
        &executable,
        "#!/bin/sh\n[ \"$7\" = --ignore-rules ] || exit 1\nshift 7\n[ \"$5\" = -q ] || exit 2\nprintf %s \"$6\" > prompt.txt\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    resolve(
        "hermes",
        &executable,
        &workspace,
        Duration::from_secs(3),
        Some("TEST_WEBHOOK_SECRET"),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(workspace.join("prompt.txt")).unwrap(),
        CONFLICT_PROMPT
    );
}

// 알 수 없는 에이전트 종류를 실행 전에 거부하는지 확인한다.
#[test_case((); "지원하지 않는 에이전트의 실행을 거부한다")]
fn resolve_rejects_unknown_agents(_: ()) {
    let error = resolve(
        "other",
        Path::new("/bin/sh"),
        Path::new("/"),
        Duration::ZERO,
        None,
    )
    .unwrap_err();
    assert!(error.contains("unsupported agent kind"), "{error}");
}

// 자식 프로세스 시작 실패가 진단으로 반환되는지 확인한다.
#[test_case((); "자식 프로세스를 시작하지 못하면 실행 오류를 보고한다")]
fn resolve_reports_spawn_failure(_: ()) {
    let error = resolve(
        "omp",
        Path::new("/bin/sh"),
        Path::new("/dev/null"),
        Duration::ZERO,
        None,
    )
    .unwrap_err();
    assert!(error.contains("omp: could not start"), "{error}");
}

// 자식의 정상 종료를 성공으로 처리하는지 확인한다.
#[test_case((); "자식 프로세스가 정상 종료하면 성공을 반환한다")]
fn successful_exit_returns_ok(_: ()) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    assert_eq!(
        wait_for_exit("omp", &mut child, Duration::from_secs(2)),
        Ok(())
    );
}

// 비정상 종료 진단에 에이전트 이름과 상태가 포함되는지 확인한다.
#[test_case((); "비정상 종료 시 에이전트 이름과 종료 코드를 보고한다")]
fn nonzero_exit_reports_the_status(_: ()) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exit 7"])
        .spawn()
        .unwrap();
    let error = wait_for_exit("hermes", &mut child, Duration::from_secs(2)).unwrap_err();
    assert!(
        error.contains("hermes") && error.contains("exit status: 7"),
        "{error}"
    );
}

// 시간 초과 시 자식이 종료되고 회수되는지 확인한다.
#[test_case((); "시간 제한을 넘긴 자식 프로세스를 종료하고 회수한다")]
fn timeout_kills_and_reaps_the_child(_: ()) {
    let mut child = Command::new("/bin/sleep").arg("5").spawn().unwrap();
    let error = wait_for_exit("omp", &mut child, Duration::ZERO).unwrap_err();
    assert!(error.contains("omp timed out"), "{error}");
    let status = child
        .try_wait()
        .unwrap()
        .expect("timeout must reap the child");
    assert!(status.signal().is_some(), "{status}");
}
