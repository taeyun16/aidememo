---
title: 추적 작업 핸드오프
description: 채팅 기록을 복사하지 않고 하나의 AideMemo 워크플로를 다른 코딩 에이전트 계정으로 넘깁니다.
---

# 추적 작업 핸드오프

공유 메모리는 연결된 모든 에이전트가 프로젝트 맥락을 사용할 수 있게 합니다.
핸드오프는 작업 주체가 바뀔 때 사용하는 명시적인 단계입니다. 같은 추적 세션을
명확한 목표와 완료 조건과 함께 지정한 에이전트 계정으로 보내고, 반환된 근거를
그 세션에 연결합니다.

> Handoff는 현재 아직 릴리스되지 않은 `main` 기능입니다. 공개 v0.1.0
> 산출물에는 이 명령이 없습니다. 자동 경로를 진행하기 전에 현재 `main`의
> CLI를 빌드하세요.
>
> ```bash
> cargo install --path crates/aidememo-cli
> aidememo handoff --help
> ```
>
> `aidememo handoff run`은 Python 런타임 의존성 없이 내장 순수 Rust 워커
> 레인을 직접 실행합니다(`packages/aidememo-agent-sdk`의
> `aidememo-worker-lane`에 위임하려면 `AIDEMEMO_WORKER_LANE_BIN`을 설정할 수
> 있습니다).

## 가장 짧은 경로

### 1. 추적 작업 시작

```bash
eval "$(aidememo session new --source-id release-team 'Redis timeout 패치 검토')"
export AIDEMEMO_ACTOR_ID=codex-one
```

`AIDEMEMO_SESSION_ID`가 설정된 동안 추가한 fact는 이 워크플로에 연결됩니다.
다음 작업자에게 필요한 결정, 실패한 시도, 교훈, 열린 질문을 기록합니다.

### 2. 목적지를 한 번만 연결

```bash
aidememo agent add codex-two --type codex \
  --home /path/to/codex-two-home \
  --workspace "$PWD" \
  --source-id release-team
```

프로필에는 경로와 라우팅 메타데이터만 들어가며 자격 증명은 저장하지 않습니다.
AideMemo는 실행 시 설정된 home을 코딩 에이전트에 전달합니다.

### 3. 활성 세션 전송

```bash
aidememo handoff send codex-two \
  --focus "Redis timeout 패치 검토" \
  --done-when "집중 테스트가 통과하고 리뷰 결과가 기록됨"
```

`send`는 환경에서 현재 세션과 발신자를 추론합니다. 채팅이나 세션 fact를
복사하지 않고 작은 assignment pointer만 저장합니다.

### 4. 수신 계정에서 이어서 작업

```bash
aidememo handoff run codex-two
```

runner는 `codex-two`의 가장 오래된 pending assignment를 accept하고, 추적
세션에서 현재 packet을 다시 만든 뒤 설정된 코딩 에이전트를 실행합니다.
결과는 같은 세션으로 반환됩니다.

### 5. 반환 결과 확인

`send`가 출력한 ID를 사용합니다.

```bash
aidememo handoff show handoff-...
aidememo handoff outbox --actor-id codex-one
```

발신자는 수신자의 vendor-local 채팅을 열지 않고도 반환 결과와 연결된 result
fact를 확인합니다.

## Rex 라이브 패인, 세션 간 이동 및 여유 호스트 핸드오프

[Rex 터미널 멀티플렉서](REX.md) 안에서는 핸드오프로 실행 중인 대화형 패인을
깨우거나, 다른 Rex 세션·분할 화면에 워커를 띄우거나, 여유가 있는 피어 호스트로
작업을 자동 오프로딩할 수 있습니다.

- **라이브 대화형 패인 깨우기(`--rex-wake`)**: 다른 Rex 세션이나 탭에서 이미
  실행 중인 Claude Code, Codex, Hermes 패인에 정제된 한 줄 깨우기 프롬프트를
  전송합니다.

  ```bash
  aidememo handoff send codex-two \
    --focus "Redis timeout 패치 검토" \
    --done-when "집중 테스트가 통과하고 리뷰 결과가 기록됨" \
    --rex-session Future \
    --rex-tab "Review Tab" \
    --rex-wake
  ```

- **Rex 윈도우 또는 분할 화면에서 실행(`--via rex` / `--rex-spawn`)**: 포그라운드
  셸 대신 Rex가 관리하는 패인 안에서 수신 워커를 실행합니다.

  ```bash
  aidememo handoff run --via rex codex-two --next
  aidememo handoff send codex-two \
    --focus "전체 통합 테스트 실행" \
    --done-when "통합 테스트 통과 및 결과 팩트 기록" \
    --rex-session Future \
    --rex-spawn window
  ```

- **여유 호스트 오프로딩(`--rex-host auto` + `--with-patch`)**: Rex 호스트들의
  CPU 부하, 가용 RAM, 활성 패인 수를 프로브해 가장 여유로운 호스트를 선택하고,
  미커밋 Git diff(최대 256 KiB)를 핸드오프 패킷에 동봉해 원격 워커가
  `--apply-patch`로 적용하게 합니다.

  ```bash
  aidememo rex hosts --probe

  aidememo handoff send codex-two \
    --rex-host auto \
    --rex-session Future \
    --rex-spawn window \
    --with-patch \
    --focus "여유 호스트에서 테스트 실행" \
    --done-when "모든 테스트 통과 및 결과 팩트 기록"
  ```

여러 호스트가 하나의 정본 SQLite WAL 저장소를 공유하려면 한 호스트를 Primary로
승격하고, Client 호스트에서 `rex -S` SSH 터널로 합류한 뒤 증분 동기화하세요.

```bash
# Primary 호스트
aidememo rex promote --port 3030 --rex-host primary-box

# Client 호스트
aidememo rex join --rex-host primary-box --port 3030 --tunnel \
  --token-file ~/.aidememo/primary.token
aidememo rex sync
```

전체 4계층 토폴로지(`Host -> Session -> Tab -> Pane`)와 `git worktree` 병렬
작업 규칙은 [`Rex 메모리 레이어`](REX.md)를 참고하세요.

## Regent와 원격 핸드오프

Primary, 클라이언트 CLI, Regent를 함께 업그레이드하세요. 이전 MCP 서버는
재시도 키를 무시할 수 있습니다. 클라이언트에서 `rex join`으로 Primary에
연결하거나 `AIDEMEMO_PRIMARY_URL`과 `AIDEMEMO_PRIMARY_TOKEN_FILE`을
설정하세요. 연결 상태 확인과 도구 호출에 같은 토큰을 사용합니다.

```bash
# 작업마다 키를 한 번 생성합니다. 응답을 받지 못하면 같은 키로 재시도합니다.
request_id=$(uuidgen)
aidememo --json handoff send reviewer --from regent --allow-unregistered \
  --auto-session --source-id rex-tab:w1 --upstream-system regent \
  --upstream-task-id 'host::w1' --focus '캐시 변경 검토' \
  --require-primary --idempotency-key "$request_id"
```

- 설정한 Primary에 연결할 수 없으면 클라이언트는 핸드오프 기록을 거부합니다.
  로컬에서만 사용한다면 `--require-primary`를 생략할 수 있습니다. 이 옵션을
  생략하고 `AIDEMEMO_OFFLINE=1`을 지정하면 로컬에서 작업합니다.
  `session handoff --dispatch`도 설정된 Primary로 보냅니다.
  `--dispatch`를 생략하면 로컬 데이터로 미리보기를 만들고, 어느 경우든
  `--output` 파일은 클라이언트에 저장합니다.
- 원격 전송 결과가 불확실하면 CLI가 0이 아닌 코드로 종료하고 `--json` 출력에
  `status=unknown`을 표시합니다. 보낸 작업 목록을 확인하고 처음과 같은 인자와
  키로 재시도하세요. 요청이 일치하면 현재 할당 정보와 `replayed=true`를
  반환합니다. Rex 패인을 다시 깨우거나 새로 열지 않으므로 패인 상태는 따로 확인하세요.
- 키의 적용 범위는 저장소, 출처, 발신 계정입니다. 같은 범위에서 같은 키로
  다른 요청을 보내면 거부됩니다. 같은 프로젝트라도 작업마다 새 키를 사용하세요.
  MCP에서는 `aidememo_handoff`에 `dispatch=true`와 `idempotency_key`를 지정합니다.
- 수신자는 온라인 상태에서 사전 동기화 없이 `handoff accept`에 표시된 명령으로
  세션을 재개할 수 있습니다. Primary에 연결할 수 없으면 세션 재개와 해당 세션의
  fact 기록이 실패합니다. 연결을 복구한 뒤 같은 세션에서 재시도하세요.
  MCP 일괄 요청에 세션을 지정한 항목이 하나라도 있으면 요청 전체에 이 규칙을
  적용합니다. 세션이 없는 일반 메모는 로컬 저장소에 기록할 수 있습니다.
- 간단한 보드가 필요하면 `aidememo_handoff_inbox`에
  `{"action":"board","upstream_system":"regent","compact":true}`를 전달하세요.
  서버는 개수 제한 전에 항목을 필터링하며 패치, 기준 커밋, 작업 공간 경로,
  요청 해시는 응답에서 제외합니다.

### Rex를 통한 Regent 전용 수신기

일반 메모를 각 호스트에 보관하려면 두 호스트 모두 `scripts/aidememo-handoff`를
`~/.local/bin`에 설치하세요. 발신 호스트에는 AideMemo CLI가 `~/.cargo/bin`에
있어야 합니다. 두 호스트에 Python 3.9 이상을 준비하고
`mkdir -p -m 700 ~/.aidememo/regent`로 전용 소켓 디렉터리를 만드세요.
발신 호스트에서 아래 두 명령을 별도 프로세스로 실행합니다. Rex 호스트와
세션은 수신 환경에 맞게 바꾸세요.

```bash
aidememo-handoff serve --actor air --store "$HOME/.aidememo/store.sqlite"
rex -S receiver-host forward new -s Regent \
  -R "~/.aidememo/regent/handoff.sock:$HOME/.aidememo/regent/handoff.sock"
```

로그인 후 두 명령이 다시 실행되도록 프로세스 관리자를 설정하세요. 이 소켓에
접근하면 지정한 계정의 Regent 작업을 보고 수락 시 세션 내용도 읽을 수 있습니다.
신뢰하는 계정으로만 전달하세요. 수신기는 일반 메모 조회나 동기화 기능을
제공하지 않습니다. Primary URL, 토큰, `rex join`, `rex sync`는 필요 없습니다.

Regent에서 `air`로 작업을 보낸 뒤 수신 호스트의 터미널에서 `aidememo-handoff`를
인자 없이 실행하세요. 작업 번호를 선택하고 발신자, 작업 목표, 완료 조건을 확인한
다음 동작을 입력합니다. 빈 줄에서 Enter를 누르면 취소됩니다. 새 작업이 도착해도
번호는 화면에 표시된 목록을 기준으로 합니다. 새 작업은 메뉴를 다시 열어 확인하세요.

| 키 | 동작 |
| --- | --- |
| `a` | 대기 중인 작업 수락 |
| `h` | 진행 중인 작업에 진행 신호 보내기 |
| `r` | 결과를 한 줄로 입력하고 성공 반환 |
| `f` | 실패 사유를 한 줄로 입력하고 보고 |

진행 상황이나 결과를 보낼 때 명령을 다시 실행하세요. 한국어 환경에서는 메뉴가
한국어로 표시됩니다. 입출력을 리디렉션하면 기본 명령은 받은 작업 목록만 JSON으로
출력하며 데이터를 변경하지 않습니다. 스크립트나 여러 줄의 결과를 보낼 때는
전체 핸드오프 ID와 하위 명령을 사용하세요.

```bash
aidememo-handoff inbox
aidememo-handoff accept "$id"
aidememo-handoff heartbeat "$id"
aidememo-handoff result "$id" "캐시 변경 검증 완료"
aidememo-handoff status "$id"
aidememo-handoff recent
aidememo-handoff receipt "$id"
```

다시 연결한 뒤 `aidememo-handoff recent`로 보고가 도착했는지 확인하세요.
터미널에서 번호를 선택하면 전체 인계 ID와 결과 미리보기가 표시됩니다.
이 화면에서는 내용을 변경할 수 없습니다. 해당 계정의 최근 Regent 보드 항목
1,000건 중 실패와 완료를 포함해 인계별 최신 보고를 최대 20건까지 보여줍니다.
시각은 수신 기기의 현지 시간입니다. 입출력을 리디렉션하면 `recent`는 결과
본문을 제외한 목록을 JSON으로 출력합니다.

`receipt "$id"`는 현재 결과 본문을 최대 500자까지 포함한 JSON을 출력합니다.
발신 호스트는 근거의 작성자, 세션, 출처가 각각 수신 계정과 인계 정보에 맞는지
확인합니다. 근거가 삭제되거나 다른 메모로 대체된 경우 본문은 비어 있습니다.
진행 중인 작업 메뉴에서도 새 결과를 입력하기 전에 마지막 실패 보고를 볼 수
있습니다. 메뉴를 연 뒤 인계가 변경됐다면 메뉴를 다시 열어 최신 상태를 확인하세요.

발신 호스트는 해당 세션에 결과를 기록하고 Regent에 fact ID를 반환합니다.
실패를 보고하려면 `--outcome failed`를 지정하세요. 연결이 끊기면
`aidememo-handoff status "$id"`로 상태를 확인하고 같은 본문과 성공·실패 여부로
`result`를 재시도할 수 있습니다. 근거만 저장됐다면 기존 ID로 반환을 마무리합니다.
현재 결과를 다시 보내도 기록 버전과 반환 시각은 유지됩니다. 완료한 작업은 본문이나
성공·실패 여부를 변경할 수 없습니다. 실패를 보고한 작업은 나중에 새 결과를
보고하거나 성공으로 마무리할 수 있습니다.

fact ID를 알고 있다면 성공·실패 여부를 그대로 지정해
`aidememo-handoff return "$id" "$fact_id"`로 재시도할 수도 있습니다.
개인정보 필터가 저장된 본문을 바꾼 경우에는 ID를 사용하세요.

## 유지되는 것

| 워크플로에 유지 | 작업자와 함께 변경 |
|---|---|
| `session_id`, 지속 가능한 fact, 결정, 실패, 결과 근거 | `actor_id`, 코딩 에이전트 설치, 런타임, 역할 |
| `source_id` 아래의 프로젝트 또는 tenant 범위 | 이 assignment의 명시적 `focus`와 `done_when` |
| 검증 가능한 fact 이력 | vendor-local 채팅 또는 프로세스 상태 |

공유 메모리와 핸드오프는 서로 보완합니다.

- **공유 메모리는 항상 켜져 있습니다.** 연결된 에이전트는 같은 source 범위
  저장소에서 지속 가능한 프로젝트 지식을 검색할 수 있습니다.
- **핸드오프는 의도적으로 사용합니다.** 지정한 작업자가 추적 작업을 이어받고
  근거를 반환해야 할 때 사용합니다.

## 수동 수신 흐름

검증된 자동 adapter가 없거나 오케스트레이터가 lifecycle을 직접 제어해야 할 때
수동 흐름을 사용합니다.

```bash
aidememo agent add cursor-review --type manual --workspace "$PWD" \
  --source-id release-team
aidememo handoff send cursor-review --focus "패치 검토"

AIDEMEMO_ACTOR_ID=cursor-review aidememo handoff inbox
AIDEMEMO_ACTOR_ID=cursor-review aidememo handoff accept handoff-...

# accept가 출력한 세션 ID를 재개한 뒤 수신자 소유 근거를 기록합니다.
eval "$(aidememo session resume --source-id release-team session-...)"
export AIDEMEMO_ACTOR_ID=cursor-review
aidememo fact add "리뷰 통과" --type note --entities Release \
  --source-id release-team --actor-id cursor-review
aidememo handoff return \
  --outcome succeeded \
  --result-fact-id 01... \
  handoff-...
```

수동 프로필에는 process adapter가 없으므로 `handoff run cursor-review`는
의도적으로 거절됩니다. 결과 fact가 전달된 세션에 연결되지 않았거나 정확한
`source_id`를 사용하지 않거나 수신 actor가 작성하지 않았다면 `return`도
fail-closed로 거절됩니다.

## 라우팅 모델

| 필드 | 역할 |
|---|---|
| `session_id` | 연속성: 수신자가 이어받는 추적 워크플로 |
| `source_id` | 범위: 워크플로가 검색할 수 있는 프로젝트, 팀 또는 tenant fact |
| `actor_id` | 주소: 사용자가 지정한 계정 또는 설치 별칭이며 인증이 아님 |
| agent/profile | 작업을 실행할 위치를 설명하는 런타임 메타데이터 |
| `focus` | 다음의 구체적인 목표 |
| `done_when` | 관찰 가능한 완료 조건 |

dispatch하지 않으면 `aidememo session handoff`는 읽기 전용 packet 미리보기로
남습니다. dispatch하면 수신자가 assignment pointer 하나를 pull하고 `accept`가
현재 세션 근거에서 packet을 다시 만듭니다.

## 운영 경계

- `handoff board`는 `ready`, `in_progress`, `attention`, `returned`
  assignment를 보여주는 파생 뷰이며 별도 Kanban 시스템이 아닙니다.
- 자동 실행의 기본 timeout은 1800초입니다. 더 긴 작업에는
  `handoff run codex-two --timeout 14400`을 사용합니다.
- 장시간 실행하는 worker는 기본 3600초마다 AideMemo heartbeat를 기록합니다.
- 연결된 Hermes card의 claim, dependency, retry, completion은 계속 Hermes가
  소유합니다. AideMemo는 외부 session pointer와 결과 근거를 전달합니다.
- assignment ledger는 메시지 broker가 아닙니다. topic, offset, consumer group,
  delivery retry, exactly-once 실행 보장이 없습니다.
- 동시에 실행되는 accept, heartbeat, return writer는 compare-and-swap revision을
  사용합니다. 자동 worker는 고유 claim token도 사용하므로 활성 assignment는 경쟁
  claim을 거절합니다. fact가 연결된 실패 assignment는 새 token으로 재claim하고
  `attempt_count`를 증가시킬 수 있습니다. stale writer는
  `transaction_conflict`로 실패합니다. 이는 lost update와 경쟁 worker의 중복 활성
  claim을 막지만 renewable worker lease나 crash retry를 제공하지는 않습니다.
- 결과 반환은 fail-closed입니다. fact는 전달된 세션과 정확한 source 범위에
  속하고 수신 actor의 작성 provenance를 가져야 합니다.
- 반환 결과는 연결된 근거이지 downstream 모델이 작업을 올바르게 완료했다는
  자동 증명이 아닙니다. `done_when`은 별도로 검증해야 합니다.

## Hermes 프로젝트와 테넌트 범위

Hermes 플러그인은 Kanban lifecycle 상태를 handoff ledger에 복제하지 않으면서
dispatcher metadata에서 기본 AideMemo 범위를 파생할 수 있습니다.

```yaml
plugins:
  aidememo:
    store_path: ~/.aidememo/hermes-shared.sqlite
    source_from_hermes: board_tenant
    actor_from_hermes_profile: true
    lock_retry_ms: 5000
```

`board`는 `HERMES_KANBAN_BOARD=aidememo`를
`source_id=hermes:board:aidememo`로 매핑합니다. 권장 `board_tenant` 모드는
`HERMES_TENANT`가 있을 때 task tenant를 덧붙이고, tenant가 없는 card는 board
범위를 공유합니다. 명시적인 plugin `source_id` 또는 `AIDEMEMO_SOURCE_ID`가
항상 우선합니다. 마찬가지로 명시적 actor가 선택형
`hermes:<HERMES_PROFILE>` provenance 매핑보다 우선합니다.

이 매핑은 신뢰된 프로세스를 위한 편의 기능이며 gateway user나 channel을
인증하지 않습니다. 고정된 plugin source 하나를 사용하는 gateway process는
그 세션들 사이에서 memory를 공유합니다. 상호 신뢰하지 않는 gateway client에는
별도 Hermes profile/gateway와 store를 실행하거나, bearer token을 고정된
`source_id` 및 `actor_id`에 바인딩하도록 AideMemo HTTP MCP를
`--auth-bindings-file`과 함께 사용하세요.

도구 수준 스키마는 [`MCP 설정`](MCP.md), SDK와 저수준 오케스트레이터 패턴은
[`에이전트 워크플로`](AGENT_WORKFLOWS.md)를 참고하세요. 토큰 없는 protocol
smoke는 `scripts/demo-agent-handoff.sh`를 실행합니다.
