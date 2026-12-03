# Git Many Manager

[English](README.md) · 한국어

Git Many Manager는 여러 Git 작업 트리를 저장소별 주기로 upstream과 동기화하는 Rust CLI 데몬입니다. 로컬 변경을 커밋하고 원격 변경을 반영한 뒤, 로컬 커밋을 강제 옵션 없이 push합니다.

## 사용 사례

- 여러 작업 트리를 관리하면서 저장소마다 다른 간격으로 upstream과 동기화합니다.
- 작업 트리 변경을 정기 스냅샷으로 기록하고 로컬과 upstream이 갈라졌을 때 변경을 통합합니다.
- 초기화된 submodule이 있는 프로젝트에서 하위 저장소를 먼저 동기화하고, 원격에 올라간 하위 커밋을 상위 저장소에 반영합니다.

## 주요 기능

- `daemon`으로 예약 동기화를 실행하고, `sync PATH`로 즉시 한 번 동기화합니다. `status --json`으로 등록 상태와 복구 진행 상황을 조회합니다.
- 변경이 있으면 스냅샷을 커밋하고 upstream과 fast-forward 또는 merge합니다. 자동 스냅샷과 병합 커밋에는 `Sync-Time`과 `Sync-Trigger`를 기록합니다.
- 지원하는 텍스트 충돌은 Hermes 또는 Oh My Pi(OMP)로 해결하고 검증한 결과를 push합니다.
- 초기화된 submodule을 가장 깊은 단계부터 처리합니다. 하위 커밋이 지정한 원격 브랜치에 있는지 확인한 뒤 상위 저장소의 gitlink를 push합니다.
- 첫 실행 분산, jitter, 실패 시 backoff, 호스트별 fetch 제한으로 요청이 한꺼번에 몰리는 것을 줄입니다.
- 작업 로그를 JSONL로 기록하고 크기에 따라 순환 보관합니다. 동기화 실패, 통합 재시도, 충돌 해결은 Discord 웹훅으로 알릴 수 있습니다.

## 자동 복구

`daemon`과 `sync ROOT`는 같은 복구 경로를 사용합니다. 다음 실행이 기록된 작업을 읽고 대상과 커밋 이력을 확인한 뒤 중단 지점에서 이어갑니다. 텍스트 충돌은 에이전트에 보내고 결과를 검증해 커밋과 push를 수행합니다. upstream이 전진하면 새 tip과 재통합하고 게시를 다시 시도합니다. 데몬은 실패 후 재시도 간격을 늘립니다.

등록된 서브모듈이 detached 상태가 되면 기존 추적 브랜치로 복귀하거나 복구 조건을 충족한 체크아웃을 확인된 upstream에 연결합니다. 자식 커밋을 게시한 뒤 부모 gitlink를 갱신합니다. 부모가 기록한 커밋에 정렬된 깨끗한 detached 체크아웃은 읽기 전용으로 유지할 수 있습니다. `status --json`에서 진행 중인 복구와 대상 경로를 보고 작업 로그에서 실패 원인을 확인할 수 있습니다.

서비스 계정에 등록 upstream 접근 권한과 동작하는 `hermes` 또는 `omp`를 준비하세요. `--agent`로 충돌 해결기를 선택하고 `--agent-bin`으로 실행 경로를 지정할 수 있습니다. 서비스 환경에서 Git과 에이전트 인증을 사용할 수 있게 구성하세요.

## 설치

Rust와 Cargo를 준비한 뒤 소스에서 빌드합니다.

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
git-many-manager status --json
git-many-manager sync /path/to/work-tree
git-many-manager daemon
```

`daemon`은 포그라운드로 실행합니다. 로그인이나 부팅 시 자동으로 시작하려면 [macOS LaunchAgent](contrib/launchd/org.example.git-many-manager.plist.example) ([운영 및 재시작 검증](docs/launchd.md)), [systemd](contrib/systemd/git-many-manager.service), [OpenRC](contrib/openrc/git-many-manager) 예제를 참고합니다.

## 설정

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

### Hermes 커밋 메시지 생성

새 스냅샷·병합·재통합 커밋의 메시지를 생성하려면 `config.json`의 `commit_message` 객체에 `harness`를 `hermes`로 지정합니다. `model`에는 제공자 계정에서 사용할 수 있는 모델 ID를 넣고 `python`, `hermes_install`, `hermes_home`에는 절대 경로를 지정합니다. `python`은 의존성이 준비된 Hermes의 Python 경로입니다. `hermes_home`에는 해당 모델의 자격 증명이 있는 전용 Hermes 데이터 디렉터리를 지정합니다. `provider`의 기본값은 `openai-codex`입니다. 모델 선택값의 `:low`는 추론 강도이며 생략하면 provider 기본값을 사용합니다. `timeout_secs`는 1~120초이며 기본값은 20초입니다. 설정 예제는 [영문 README](README.md#optional-hermes-commit-messages)에 있습니다.

Hermes에는 변경 유형·건수·줄 통계와 `public_paths`에 지정한 경로를 전달합니다. `public_paths`의 키는 숫자 등록 ID이며 각 경로는 등록 루트 기준으로 정확히 지정합니다. 하위 경로에는 서브모듈 접두사를 포함합니다. 경로 형식과 이름을 검사하며 한 요청에 경로 최대 16개와 전체 8 KiB를 적용합니다. 생성 설정을 생략하거나 생성에 실패하면 기본 커밋 메시지를 사용합니다. 실패 유형은 작업 로그에 남깁니다.

### 기본 설정

다음은 기본값을 명시한 `config.json` 예제입니다.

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

저장소별 주기는 `add --interval SECONDS`로 지정합니다. 충돌 해결기는 `--agent hermes` 또는 `--agent omp`로 선택합니다. 등록 정보는 `registry.json`에 저장됩니다.

Discord 알림을 사용하려면 상태 디렉터리의 `.env`에 `DISCORD_WEBHOOK_URL=발급받은_URL`을 추가하고 파일 권한을 `0600`으로 설정합니다. 저장소마다 다른 채널을 사용하려면 `add --webhook-env NAME`으로 변수 이름을 지정합니다. 같은 이름의 프로세스 환경 변수가 있으면 `.env`보다 우선합니다.

## 운영 참고

- [등록 upstream의 tracking ref 정책](docs/tracking-refs.md): refspec 매핑과 fetch·push 이후 ref 갱신 동작을 설명합니다. 원격을 구분하는 `pre-push` 훅에서는 두 번째 인자인 push URL을 사용합니다. 첫 번째 인자에는 임시 원격 이름이 전달됩니다.
- [데몬 종료와 재시작](docs/shutdown.ko.md): `SIGINT` 또는 `SIGTERM`을 받으면 새 작업 배정을 멈추고 실행 중인 작업에 공통 30초의 유예 시간을 부여합니다.

## 제거 및 운영 한계

### 등록 해제 및 제거

- `git-many-manager remove PATH`로 저장소 등록을 해제합니다. 작업 트리와 이미 생성하거나 push한 커밋은 유지됩니다. 등록할 때 `--state-dir`를 지정했다면 등록 해제에도 같은 경로를 사용합니다.
- 프로그램을 제거하려면 포그라운드 데몬을 `Ctrl-C`로 종료하거나 등록한 서비스를 중지하고 자동 시작 설정을 해제한 뒤, 설치한 바이너리를 삭제합니다. 등록 정보와 로그가 더 이상 필요하지 않으면 상태 디렉터리도 삭제합니다.

### 운영 한계

- 주 대상은 macOS이며 Linux용 서비스 예제도 제공합니다.
- 자동 커밋은 서명하지 않으며 `git add -A`로 무시되지 않은 새 파일과 추적 파일의 수정·삭제를 포함합니다. 서명 필수 정책과의 호환성을 확인하고 등록 전에 추적 파일과 무시 규칙을 검토합니다.
- 충돌 해결 시 설정한 에이전트에 충돌 텍스트를 전달합니다. 커밋 메시지 생성에는 위에서 설명한 별도의 변경 요약을 사용합니다.
- 서브모듈을 게시하려면 upstream이 연결된 로컬 브랜치가 필요합니다. 자동 처리는 등록된 구조에서 재귀 깊이 32단계, 서브모듈 1,024개, 서브모듈이 있는 저장소당 미게시 커밋 256개까지 지원합니다.
- 네트워크 fetch 제한은 같은 상태 디렉터리를 공유하는 CLI와 데몬의 요청에 적용합니다.

## 라이선스

[MIT 라이선스](LICENSE)
