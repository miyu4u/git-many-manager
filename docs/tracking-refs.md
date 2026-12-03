# 등록 upstream의 tracking ref 정책

등록한 upstream을 fetch할 때 `remote.<name>.fetch`의 유효한 refspec에서 대응 tracking ref 하나를 선택한다. 기본 `+refs/heads/*:refs/remotes/origin/*` 설정과 사용자 지정 destination을 지원한다. full ref 이름의 exact source와 단일 wildcard 매핑을 해석하고 negative refspec으로 제외한 upstream에는 tracking 갱신을 생략한다.

## 매핑과 갱신 범위

- 매핑이 없으면 기존 FETCH_HEAD 기반 동기화를 계속한다. 이 경우 해당 upstream에 대한 tracking ref와 ahead/behind 표시는 사용자 Git 설정에 따른다. 매핑은 Git upstream 조회와 같이 full ref 이름으로 판정하며, `main:refs/remotes/custom/main`처럼 축약 source만 지정된 설정은 `refs/heads/main`의 tracking 매핑으로 사용하지 않는다.
- 축약 negative source `^main`도 full ref인 `refs/heads/main`을 제외하지 않는다. 빈 source `:refs/cache/head`는 Git에서 원격 HEAD를 뜻하지만 등록한 full upstream의 매핑으로 사용하지 않는다.
- 여러 destination에 대응하거나 refspec 형식이 잘못되면 전송 전에 오류를 반환한다. `refs/heads/`, `refs/tags/` destination과 symbolic tracking ref에도 오류를 반환한다.
- fetch는 등록한 upstream 하나를 가져와 FETCH_HEAD의 commit OID를 검증한다. 대응 tracking ref 하나만 같은 OID로 갱신한다. 관련 없는 tracking ref, tag, 작업 브랜치는 유지한다.
- fast-forward 완료 시 tracking ref는 가져온 upstream OID를 가리킨다. 로컬 브랜치가 같은 OID이면 Git의 ahead/behind 결과는 `0 0`이다.
- push 성공 시 선택한 tracking ref를 게시한 commit OID로 갱신한다. 등록 remote의 push URL과 기존 원격 검증을 사용한다. 해당 Git 프로세스에만 fetch 매핑이 없는 임시 remote 이름을 구성하여 Git의 자동 tracking 갱신을 제어하고, 등록 remote의 `receivepack`, `proxy`, `proxyAuthMethod` 설정을 전달한다. 저장소의 remote 설정은 유지한다. `pre-push` hook을 실행하고 hook의 거부 결과를 따른다. hook의 첫 번째 인자는 해당 프로세스의 임시 remote 이름(`gmm-push-…`), 두 번째 인자는 등록한 push URL이다. 원격명에 따라 분기하는 hook은 이 임시 이름 계약과 두 번째 인자를 함께 고려해야 한다.

## 원격 이력 변경과 동시 수정

기존 tracking OID에서 새 OID로 fast-forward할 수 있으면 갱신한다. 원격 이력이 재작성된 경우에는 대응 fetch refspec의 `+`가 있을 때 갱신한다. `+`가 없으면 오류를 반환한다. 같은 destination의 중복 매핑은 하나로 취급하고, 중복된 모든 refspec에 `+`가 있을 때 이력 재작성을 허용한다. 매핑이 없는 upstream은 FETCH_HEAD 기반의 기존 동기화·충돌 처리 정책을 따른다.

전송 전 관측한 ref 값과 매핑을 갱신 시 다시 확인하고 compare-and-swap으로 ref를 기록한다. 전송 중 관측한 ref OID 또는 매핑이 달라지면 오류를 반환한다. symbolic ref는 전송 전후 검사에서 거부한다. 최종 검사와 CAS 사이에 같은 OID의 symbolic ref로 교체되는 경우 Git의 OID 기반 CAS가 해당 ref를 direct ref로 바꿀 수 있다. `--no-deref`를 적용하므로 symbolic target의 작업 브랜치 OID는 유지된다. fetch 실패 시 로컬 동기화를 진행하지 않는다. 원격 push가 완료된 뒤 로컬 tracking 갱신이 실패하면 진단에 원격 게시 완료와 로컬 갱신 실패를 함께 표시한다. 해당 진단을 확인한 뒤 refspec과 현재 ref 값을 점검하고 다시 동기화한다.

FETCH_HEAD 검증과 submodule 게시 검증은 이 정책과 함께 적용한다.
