# Git Many Manager

[English](README.md) · 한국어

Git Many Manager는 여러 Git 작업 트리를 저장소별 주기로 upstream과 동기화하는 Rust CLI 데몬입니다. 로컬 변경을 커밋하고 원격 변경을 반영한 뒤, 로컬 커밋을 강제 옵션 없이 push합니다.

## Use Cases

- 여러 작업 트리를 관리하면서 저장소마다 다른 간격으로 upstream과 동기화합니다.
- 자동 커밋이 허용된 작업 트리의 변경을 주기적으로 기록하고, 충돌 해결 커밋만 검토 후 push하도록 운영합니다.
- 초기화된 submodule이 있는 프로젝트에서 하위 저장소를 먼저 동기화하고, 원격에 올라간 하위 커밋을 상위 저장소에 반영합니다.

## Features

- `daemon`으로 예약 동기화를 실행하고, `sync PATH`로 즉시 한 번 동기화합니다. `status --json`으로 등록 상태와 승인 대기 정보를 조회합니다.
- 변경이 있으면 스냅샷을 커밋하고 upstream과 fast-forward 또는 merge합니다. 자동 스냅샷과 병합 커밋에는 `Sync-Time`과 `Sync-Trigger`를 기록합니다.
- `hermes` 또는 `omp`로 텍스트 충돌을 해결할 수 있습니다. `--auto-push false`를 설정하면 충돌 해결 커밋은 `approve PATH`로 승인한 뒤 push합니다. 정상 동기화의 push는 계속 수행합니다.
- 초기화된 submodule을 가장 깊은 단계부터 처리합니다. 하위 커밋이 지정한 원격 브랜치에 있는지 확인한 뒤 상위 저장소의 gitlink를 push합니다.
- 첫 실행 분산, jitter, 실패 시 backoff, 호스트별 fetch 제한으로 요청이 한꺼번에 몰리는 것을 줄입니다.
- 작업 로그를 JSONL로 기록하고 크기에 따라 순환 보관합니다. 동기화 실패, 중지, 승인 대기, 충돌 해결은 Discord 웹훅으로 알릴 수 있습니다.

## 복구

`status --json`의 `state`, `pending_commit`, `pending_module`을 확인합니다. 통합이 중단되면 `resume PATH`가 기록된 대상, merge 부모와 현재 Git 상태를 대조합니다. abort가 확인되면 재개하고, 완료된 merge는 검토 대기로 전환합니다. 정확한 커밋과 submodule을 검토한 뒤 `approve PATH`를 실행하세요. 승인은 push 전에 저장되므로 중단되면 `approve`를 재실행해 원격을 확인하고 이미 push한 커밋을 중복 발행하지 않고 마무리합니다. 원격 이력이 분기되면 수동 조사와 재통합이 필요합니다.

기존 형식의 중단·차단 상태는 근거가 부족하므로 수동 abort 후에도 보류됩니다. 중단된 snapshot은 기록된 tree·커밋 메시지·부모·대상과 깨끗한 작업 트리가 일치할 때만 재개하며, 근거가 없는 이전 snapshot은 수동 확인이 필요합니다. 상태 파일을 보존하고 루트와 submodule의 HEAD, Git 작업 및 원격 ref를 확인하세요. merge가 진행 중이지 않다는 이유만으로 hold를 제거하지 마세요. 손상된 상태나 변경된 대상도 복구를 중단하며, fetch와 push 대상의 브랜치 OID가 다르면 승인을 보류합니다.

대상 정보가 없는 구형 pending은 조회할 수 있지만 `approve`가 현재 등록 정보로 원래 대상을 추정하지 않습니다. 모든 관리자 프로세스를 중지하고 등록 및 상태 파일을 백업하세요. 수동 마이그레이션 전 신뢰할 수 있는 과거 근거로 원래 원격, 브랜치, endpoint, submodule과 정확한 커밋을 독립적으로 확인해야 합니다. 현재 등록 정보만으로는 원래 대상을 증명할 수 없으며 자동 마이그레이션 명령은 없습니다. 원래 대상을 확인할 수 없으면 hold를 유지하고 자동 동기화를 켜지 않은 채 저장소를 수동으로 처리하세요.

## Installation

별도 바이너리를 배포하지 않으므로 Rust와 Cargo를 준비한 뒤 소스에서 빌드합니다.

```sh
git clone https://github.com/miyu4u/git-many-manager.git
cd git-many-manager
cargo build --release
./dist/release/git-many-manager --version
```

`git-many-manager`를 명령 이름으로 실행하려면 `dist/release`를 `PATH`에 추가하거나 바이너리를 `PATH`에 있는 디렉터리로 복사합니다. 실행 계정에 `git`을 준비하고, Discord 알림을 사용하면 `curl`도 설치합니다. 충돌 해결 에이전트는 `PATH`에 두거나 등록 시 `--agent-bin`으로 실행 파일의 절대 경로를 지정합니다.

등록할 작업 트리에는 upstream을 설정하고 실행 계정의 Git 커밋 작성자 정보와 비대화형 원격 인증을 준비합니다.

아래 예제의 `/path/to/work-tree`를 실제 작업 트리 경로로 바꿉니다.

```sh
git-many-manager add /path/to/work-tree --interval 300
git-many-manager status
git-many-manager daemon
```

`daemon`은 포그라운드로 실행합니다. 로그인이나 부팅 시 자동으로 시작하려면 [macOS LaunchAgent](contrib/launchd/org.example.git-many-manager.plist.example), [systemd](contrib/systemd/git-many-manager.service), [OpenRC](contrib/openrc/git-many-manager) 예제를 참고합니다.

## Configuration

기본 상태 디렉터리는 `~/.local/state/git-many-manager`입니다. `--state-dir DIR`로 바꿀 수 있으며, CLI와 데몬에 같은 경로를 지정합니다. 디렉터리는 실행 계정이 소유해야 하며, 권한은 `0700`을 권장합니다.

운영 설정은 상태 디렉터리의 `config.json`에 작성합니다. 파일이나 필드를 생략하면 기본값을 사용하며, 변경한 뒤에는 데몬을 재시작합니다.

| 설정 키 | 기본값 | 설명 |
| --- | --- | --- |
| `schema_version` | `1` | 설정 형식의 버전입니다. 새 파일에는 정수 `1`을 지정합니다. |
| `log.path` | `operations.jsonl` | `.jsonl`로 끝나는 로그 경로입니다. 상대 경로는 상태 디렉터리를 기준으로 해석합니다. |
| `log.max_bytes` | `10485760` | 다음 레코드를 추가하면 이 크기를 넘을 때 로그를 순환합니다. 단위는 바이트입니다. |
| `log.keep_files` | `5` | 이전 로그를 보관할 개수입니다. `0`이면 이전 로그를 보관하지 않습니다. |
| `scheduler.initial_spread_secs` | `300` | 첫 실행을 등록 주기와 이 값 중 작은 범위 안에 분산합니다. `0`이면 즉시 실행 후보가 됩니다. |
| `scheduler.jitter_enabled` | `true` | 정상 주기와 실패 후 재시도에 무작위 지연을 더합니다. |
| `scheduler.jitter_max_secs` | `30` | 무작위 지연의 최대 초입니다. |
| `scheduler.backoff_initial_secs` | `30` | 예약 동기화 실패 시 적용하는 backoff의 초기 초입니다. |
| `scheduler.backoff_max_secs` | `900` | 연속 실패 시 두 배씩 늘어나는 backoff의 최대 초입니다. |
| `fetch.min_interval_ms` | `4000` | 동일 호스트에 대한 네트워크 fetch의 최소 시작 간격입니다. `0`이면 간격 제한을 해제합니다. |
| `fetch.max_concurrent` | `2` | 동일 호스트에서 동시에 실행할 수 있는 fetch 수입니다. `1`부터 `8`까지 지정합니다. |

다음은 기본값을 모두 명시한 `config.json` 예제입니다.

```json
{
  "schema_version": 1,
  "log": {
    "path": "operations.jsonl",
    "max_bytes": 10485760,
    "keep_files": 5
  },
  "scheduler": {
    "initial_spread_secs": 300,
    "jitter_enabled": true,
    "jitter_max_secs": 30,
    "backoff_initial_secs": 30,
    "backoff_max_secs": 900
  },
  "fetch": {
    "min_interval_ms": 4000,
    "max_concurrent": 2
  }
}
```

저장소별 주기와 정책은 `add`의 옵션으로 지정합니다. 주기는 `--interval SECONDS`, 충돌 해결 에이전트는 `--agent hermes|omp`, 충돌 해결 커밋의 자동 push 여부는 `--auto-push true|false`로 설정합니다. 등록 정보는 `registry.json`에 저장됩니다.

Discord 알림을 사용하려면 상태 디렉터리의 `.env`에 `DISCORD_WEBHOOK_URL=발급받은_URL`을 추가하고 파일 권한을 `0600`으로 설정합니다. 저장소마다 다른 채널을 사용하려면 `add --webhook-env NAME`으로 변수 이름을 지정합니다. 같은 이름의 프로세스 환경 변수가 있으면 `.env`보다 우선합니다.

## Removal and Limitations

### 등록 해제 및 제거

- `git-many-manager remove PATH`로 저장소 등록을 해제합니다. 작업 트리와 이미 생성하거나 push한 커밋은 유지됩니다. 등록할 때 `--state-dir`를 지정했다면 등록 해제에도 같은 경로를 사용합니다.
- 프로그램을 제거하려면 포그라운드 데몬을 `Ctrl-C`로 종료하거나 등록한 서비스를 중지하고 자동 시작 설정을 해제한 뒤, 설치한 바이너리를 삭제합니다. 등록 정보와 로그가 더 이상 필요하지 않으면 상태 디렉터리도 삭제합니다.

### 운영 한계

- 주 대상은 macOS이지만 Linux용 서비스 예제를 제공합니다.
- 자동 커밋은 서명하지 않으며 `git add -A`로 무시되지 않은 새 파일과 추적 파일의 수정·삭제를 포함합니다. 서명 필수 정책과의 호환성을 확인하고 등록 전에 추적 파일과 무시 규칙을 검토합니다.
- 충돌 해결 에이전트에는 충돌 텍스트 사본을 전달합니다. 에이전트의 파일 도구 권한 제한은 OS 샌드박스가 아니므로, 신뢰하는 에이전트를 사용하고 에이전트와 모델 제공자에게 충돌 내용을 공유할 수 있는 작업 트리만 등록합니다.
- 쓰기가 필요한 submodule에는 로컬 브랜치와 upstream이 필요합니다. Detached submodule은 읽기 전용으로 처리하며, gitlink 충돌이나 `.gitmodules` 변경은 수동으로 처리합니다. 자동 처리 한도는 재귀 깊이 32단계, 하위 저장소 1,024개, submodule이 있는 저장소의 미게시 커밋 256개입니다.
- 네트워크 fetch 제한은 상태 디렉터리를 공유하는 CLI와 데몬에 적용합니다. 여러 기기의 요청을 합산해 제한하는 기능은 제공하지 않습니다.

## License

[MIT 라이선스](LICENSE)