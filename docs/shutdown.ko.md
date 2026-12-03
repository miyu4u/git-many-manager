# 데몬 종료와 재시작

## 종료 계약

SIGINT·SIGTERM을 받으면 scheduler가 신규 저장소 작업 배정을 중단한다. 실행 중인 모든 worker는 종료 요청 관측 시점부터 30초의 공통 유예 시간을 공유한다. 관측 지연은 scheduler·process polling 간격의 영향을 받는다. 각 Git·agent 호출과 fetch 슬롯 대기는 같은 기한을 검사하므로 재귀 작업에서도 호출 횟수에 따라 유예 시간이 늘어나지 않는다.

유예 시간 안에 작업이 끝나면 데몬은 exit code 0으로 종료한다. 기한이 지나면 실행 중인 Git·agent·webhook 하위 프로세스 그룹에 SIGKILL을 보내고 직접 자식을 회수한다. fetch 슬롯 대기는 오류로 끝나며 worker는 저장된 복구 상태를 유지한 채 종료한다. 기한 초과는 데몬의 오류 종료로 전달된다. 잠금 핸들은 worker와 데몬 종료 과정에서 닫힌다. 잠금 파일의 존재 여부와 실제 잠금 보유 여부는 각각 확인한다.

## 서비스 매니저 설정

systemd 예제는 TimeoutStopSec=45s와 KillMode=mixed를 사용한다. 최초 SIGTERM은 데몬에 전달되고 45초 이후 남은 서비스 cgroup 전체가 종료된다. OpenRC 예제는 TERM/45/KILL/5와 rc_cgroup_cleanup=yes를 사용한다. OpenRC 호스트는 서비스별 cgroup 지원을 활성화해야 잔여 자식을 정리할 수 있다. OpenRC 0.63은 cgroup v2의 서비스 경로를 정리 검사에서 놓치므로, 예제는 `cgroup.kill`이 있는 경우 stop 후 해당 그룹에 남은 프로세스를 직접 회수한다. launchd 예제의 ExitTimeOut은 45초다. 30초의 작업 유예 이후 남은 시간은 worker 정리와 서비스 매니저의 최종 회수에 사용한다. 운영 환경의 filesystem·kernel 호출 정지는 서비스 매니저의 최종 강제 종료로 처리한다.

## 강제 종료와 복구

SIGKILL은 데몬의 정리 코드를 건너뛴다. 서비스를 강제 종료할 때는 하위 프로세스까지 정지했는지 확인한 다음 재시작한다. 데몬 PID를 직접 종료하거나 `launchctl kill SIGKILL`로 데몬만 종료하면 별도 프로세스 그룹에서 실행 중인 에이전트가 남을 수 있다. 이 경우 해당 서비스에 속한 그룹을 확인하고 함께 종료한다. OS는 종료된 프로세스의 파일 잠금을 해제한다. 상태 파일과 미승인 커밋은 보존한다.

재시작 후 status --json으로 pending·interrupted_integration·blocked 상태를 확인한다. pending 커밋은 approve로 명시적으로 승인하며, 중단된 통합은 resume 또는 reconcile 계약에 따라 처리한다. 데몬 재시작과 자동 sync는 미승인 커밋을 자동 승인하지 않는다. webhook 재전송 실패는 저장된 이벤트로 남아 다음 실행에서 재시도된다.

## 검증

runtime의 shutdown 테스트는 응답이 멈춘 HTTP fetch와 동일 호스트 슬롯 대기 중 SIGTERM, 40초 이내 오류 종료, 연결 종료, 신규 작업 차단과 재시작 잠금 회수를 검사한다. E2E의 agent_shutdown 테스트는 장시간 agent의 정상 완료와 기한 초과 시 agent 및 그 자식의 종료를 검사한다. 또한 pending 상태에서 정상 종료와 SIGKILL을 번갈아 반복하면서 재시작, 미승인 커밋과 원격 상태 보존을 확인한 뒤 명시적으로 승인한다. 별도 테스트는 agent 실행 중 데몬을 SIGKILL하고 남은 그룹을 직접 종료한 다음 sync와 재시작을 반복한다. 서비스 설정 단위 테스트는 공통 유예 시간보다 긴 매니저 제한과 잔여 프로세스 정리 옵션을 검사한다. 이 테스트는 실제 서비스 매니저가 강제 종료 시 서비스 전체를 회수하는지 검증하지 않는다.
