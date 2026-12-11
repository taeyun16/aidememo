---
title: Rex 메모리 레이어
description: Rex 터미널 멀티플렉서 안에서 AideMemo를 로컬 우선 메모리 및 CAS 핸드오프 계층으로 사용합니다.
---

<p><img src="/img/aidememo-logo.png" alt="AideMemo logo" width="56" height="56" /> &nbsp;&nbsp; <img src="/img/rex-icon.png" alt="Rex terminal icon" width="56" height="56" /></p>

# Rex 메모리 레이어

[Rex](https://www.superlogical.com/rex)(`>= 1.0.1`)는 Lua 설정, 세션 복원(`OSC 7577`), 프로그램 상태 추적(`OSC 7501`), 멀티 호스트 SSH 포트 포워딩을 지원하는 프로그래머블 터미널 멀티플렉서입니다. AideMemo는 Rex와 결합해 로컬 우선 메모리 및 Compare-and-Swap(CAS) 핸드오프 포인터 계층으로 동작하며, 대화형 코딩 에이전트와 워커 패인이 탭 격리를 유지한 채 프로젝트 컨텍스트를 공유하도록 합니다.

## 1. 3계층 분리

AideMemo는 터미널 실행, 메모리 저장, 에이전트 오케스트레이션을 명확히 분리합니다.

| 계층 | 역할 | 예시 |
|---|---|---|
| **Rex 실행 평면** | 윈도우/패인 생명주기, SSH 터널, 상태 배지, 세션 복원 | `rex`, Lua 팔레트 액션, `OSC 7501`, `OSC 7577` |
| **AideMemo 메모리 + CAS 핸드오프 포인터 평면** | 내장 SQLite 3.51 WAL 저장소(FTS5 + JSONB + semantic HNSW) 및 revision 기반 할당 포인터 | `aidememo`, `~/.aidememo/store.sqlite`, `aidememo_handoff` |
| **코딩 에이전트** | 패인 내부의 대화형 추론, 코드 수정, 명시적 팩트 기록 | Claude Code, Codex, Cursor, OpenCode, Antigravity, Hermes Agent, pi |

상위 플릿 제어(fleet control)는 AideMemo 바깥에 남습니다. 스케줄링, 재시도, 작업 생명주기는 호출자나 상위 오케스트레이터(예: Hermes Kanban 또는 사용자 스크립트)가 소유하며, AideMemo는 메시지 브로커나 플릿 컨트롤러가 아닙니다.

## 2. 단일 명령 무설정 부트스트랩

다음 명령 한 줄이면 Rex 연동, 공용 SQLite WAL 원장 승격, 감지된 코딩 에이전트 등록을 한 번에 완료합니다.

```bash
aidememo rex setup --force
```

`aidememo rex setup --force`는 네 단계를 원자적으로 처리합니다.

1. **Rex Lua 통합**: `~/.config/rex/aidememo.lua`와 `~/.config/rex/aidememo-events.lua`를 설치하고, `~/.config/rex/init.lua`에 `require("aidememo")`를 삽입한 뒤 `rex config check`를 실행합니다.
2. **전역 WAL 저장소 승격**: 별도 지정이 없는 기본 저장소를 `~/.aidememo/store.sqlite`로 승격하고 `~/.aidememo/config.toml`에 `store.lock_retry_ms = 5000`을 설정해, 여러 탭의 CLI/MCP 호출자가 잠금 경합 없이 하나의 WAL 데이터베이스를 공유하게 합니다(기존 `store.path`를 유지하려면 `--keep-store` 사용).
3. **에이전트 스킬 및 사용자 범위 MCP**: `~/.agents/skills/aidememo`와 에이전트별 스킬을 설치하고, 사용자 범위 MCP 서버를 등록합니다(예: 모든 탭에서 보이도록 `claude mcp add -s user` 실행).
4. **`SessionStart` 훅**: Claude Code(`~/.claude/settings.json`)와 Codex(`~/.codex/hooks.json`)에 `aidememo rex session-start --agent <AGENT>`를 실행하는 `SessionStart` 훅을 등록합니다.

자주 쓰는 옵션과 수동 재로드 명령은 다음과 같습니다.

```bash
# 파일을 쓰지 않고 변경 예정 내역만 출력
aidememo rex setup --print

# 에이전트 부트스트랩 건너뛰기 또는 파일 기반 전체 에이전트 대상 설치
aidememo rex setup --no-agents
aidememo rex setup --force --all-agents

# Rex 설정을 수동으로 검증하고 리로드
rex config check
rex config reload
```

설치 전에 이미 열려 있던 대화형 에이전트 패인에서는 `/mcp` 재연결을 실행하거나 Rex 팔레트 액션 `aidememo_prime_pane`(`AideMemo: Prime Current Agent Pane`)을 호출하세요. 이 액션은 해당 패인에 `aidememo rex session-start` 실행(또는 `aidememo_context` 및 `aidememo_handoff_inbox` 호출)을 안내하는 한 줄 프롬프트를 전송합니다.

## 3. 4계층 토폴로지 (`Host -> Session -> Tab -> Pane`)

AideMemo는 Rex의 전체 4계층 구조인 **Host -> Session -> Tab -> Pane**을 추적합니다.

```mermaid
flowchart TB
  host["Host (host_id)<br/>로컬 또는 원격 SSH 피어"]
  session_work["Session: work<br/>rex-session:&lt;id&gt;"]
  session_future["Session: Future<br/>rex-session:&lt;id&gt;"]
  tab_a["Tab A (window_id)<br/>쓰기 scope: rex-tab:&lt;window_id&gt;"]
  tab_b["Tab B (window_id)<br/>쓰기 scope: rex-tab:&lt;window_id&gt;"]
  pane_1["Pane 1 ($REX_BLOCK)<br/>Claude Code"]
  pane_2["Pane 2 ($REX_BLOCK)<br/>Codex"]
  pane_3["Pane 3 ($REX_BLOCK)<br/>Worker"]
  read_merge["다중 소스 읽기 scope<br/>rex-tab:A|rex-tab:B"]

  host --> session_work
  host --> session_future
  session_work --> tab_a
  session_future --> tab_b
  tab_a --> pane_1
  tab_a --> pane_2
  tab_b --> pane_3
  tab_a -. "aidememo rex link" .-> read_merge
  tab_b -. "aidememo rex link" .-> read_merge
```

`rex.tab_isolation = true`(기본값)일 때 각 Rex 탭(`window_id`)은 `~/.aidememo/rex-sessions.json`에 `host_id::window_id` 키로 기록되며 독립된 기본 쓰기 네임스페이스 `rex-tab:<window_id>`를 갖습니다. 같은 탭 안에서 분할된 패인들은 해당 탭의 `source_id`와 추적 중인 `aidememo_session_id`를 자동으로 공유합니다.

탭이나 세션을 연결하면 쓰기는 항상 현재 탭의 기본 `source_id`에 고정되고, 읽기는 기본 범위와 연결된 네임스페이스를 `|`로 합쳐 조회합니다.

```bash
# 호스트 내 세션과 탭 목록 조회
aidememo rex sessions
aidememo rex tabs --session Future
aidememo rex tabs --all

# source_id와 session_history 계보를 유지한 채 탭을 다른 Rex 세션으로 이동
aidememo rex move-tab "Build Tab" --to Future --focus

# | 다중 소스 읽기를 위해 다른 탭, 전체 Rex 세션, 또는 공용 그룹 연결
aidememo rex link "Future:Build Tab"
aidememo rex link --session Future
aidememo rex link --group team-sprint "Worker Tab"

# 현재 탭에서 특정 연결 또는 모든 연결 제거
aidememo rex unlink "Review Tab"
aidememo rex unlink --all
```

수동 세션 바인딩은 `aidememo rex status`, `aidememo rex bind`, `aidememo rex unbind`로 관리할 수 있습니다.

## 4. 라이브 패인 및 워커 핸드오프

AideMemo는 동일한 CAS 할당 원장(`aidememo handoff send` / `accept` / `return`) 위에서 두 가지 Rex 네이티브 핸드오프 패턴을 지원합니다.

- **라이브 패인 깨우기(`--rex-wake`)**: 별도 Rex 패인에 열린 장기 대화형 에이전트에 정제된 한 줄 프롬프트(`aidememo rex wake`)를 전송해 작업을 넘깁니다.

  ```bash
  aidememo handoff send reviewer \
    --focus "Review the SQLite WAL lock retry patch" \
    --done-when "Focused tests pass and review fact recorded" \
    --rex-session Future \
    --rex-tab "Review Tab" \
    --rex-wake
  ```

- **순수 Rust 워커 실행(`--via rex` 또는 `--rex-spawn`)**: Python 런타임 의존성 없이 Rex 윈도우 또는 분할 패인 안에서 일회성 워커를 실행합니다.

  ```bash
  # 대기 중인 핸드오프를 Rex 윈도우/분할 화면에서 실행
  aidememo handoff run --via rex codex-two --next

  # 또는 dispatch와 동시에 워커용 Rex 윈도우 생성
  aidememo handoff send codex-two \
    --focus "Run regression suite" \
    --done-when "All tests pass and result fact recorded" \
    --rex-session Future \
    --rex-spawn window
  ```

여러 에이전트가 병렬 Rex 패인에서 같은 저장소를 수정할 때는 각 워커에 별도의 `git worktree`를 할당하고, `--store`는 단일 공용 `~/.aidememo/store.sqlite` WAL 원장을 가리키면서 `--actor-id`만 서로 다르게 지정하세요.

```bash
git worktree add ../repo-worker-a -b feat/worker-a
git worktree add ../repo-worker-b -b feat/worker-b
```

## 5. 멀티 호스트 클러스터 및 여유 호스트 핸드오프

노트북과 원격 빌드/GPU 머신처럼 여러 Rex 호스트를 함께 사용할 때, AideMemo는 호스트 리소스를 프로브해 자동으로 여유 호스트에 작업을 오프로딩하거나 Primary/Client 클러스터로 동기화합니다.

```bash
# 모든 호스트의 CPU 부하, 가용 RAM, 연결 상태, 활성 세션/패인 수 프로브
aidememo rex hosts --probe

# 여유 호스트를 자동 선택하고 미커밋 Git diff(<=256 KiB)를 동봉해 전송
aidememo handoff send reviewer \
  --rex-host auto \
  --rex-session Future \
  --rex-spawn window \
  --with-patch \
  --focus "Run full test suite on spare host" \
  --done-when "Tests pass and result fact recorded"
```

멀티 호스트 Rex 클러스터에서 하나의 정본 저장소를 공유하려면 다음과 같이 구성합니다.

```bash
# Primary 호스트: 인증된 mcp-serve를 시작하고 ~/.aidememo/primary.token 생성
aidememo rex promote --port 3030 --rex-host primary-box

# Client 호스트: `rex -S` SSH 터널을 열고 rex.primary_url을 Primary로 설정
aidememo rex join --rex-host primary-box --port 3030 --tunnel --token-file ~/.aidememo/primary.token

# Client 캐시와 Primary 간 양방향 증분 동기화
aidememo rex sync

# Client 호스트를 단독 로컬 모드로 복귀
aidememo rex leave
```

MCP에서는 `aidememo_handoff_inbox`의 `action: "topology"` 또는 `action: "hosts"`로 Rex 세션·탭·호스트 점수를 조회하고, `aidememo_handoff`의 `rex_host: "auto"`, `rex_session`, `rex_tab`, `rex_wake`, `rex_spawn`, `with_patch` 인자를 사용할 수 있습니다. 전체 도구 스키마와 생명주기 규칙은 [`MCP 설정`](MCP.md)과 [`추적 작업 핸드오프`](HANDOFF.md)를 참고하세요.

## 6. 터미널 프로토콜, 팔레트 액션 및 진단

### 터미널 프로토콜 (`OSC 7501` & `OSC 7577`)

- **프로그램 상태 (`OSC 7501`)**: `aidememo`는 `app=aidememo`로 `working`, `blocked`, `done`, `error` 상태를 방출합니다. 모든 세션에서 상태 전이를 기록하고 데스크톱 알림을 받으려면 이벤트 리스너를 실행하세요.

  ```bash
  rex do ~/.config/rex/aidememo-events.lua --all
  ```

- **재개 신뢰 규칙 (`OSC 7577`)**: `~/.config/rex/aidememo.lua`는 `resume.trust.aidememo_watch`, `resume.trust.aidememo_serve`, `resume.trust.aidememo_pending` 규칙을 등록해 Rex 재시작 후 장기 실행 프로세스를 안전하게 복원합니다. `aidememo`는 자식 프로세스를 실행할 때 `OSC7577_TOKEN`을 제거해 자식 CLI가 부모 패인의 재개 프레임을 위조하지 못하게 합니다.

### 8개 Lua 팔레트 액션

`~/.config/rex/aidememo.lua`는 8개의 Rex 커맨드 팔레트 액션을 등록하며 모든 호출에 `REX_BLOCK`을 전달합니다.

| 액션 이름 | 용도 |
|---|---|
| `aidememo_search` | 검색어를 입력받아 `aidememo search`를 실행하고 선택한 팩트를 엽니다 |
| `aidememo_remember` | 팩트 타입을 고르고 지속 가능한 팩트를 기록합니다 |
| `aidememo_handoff_board` | `ready`, `in_progress`, `attention`, `returned` 상태의 핸드오프를 탐색합니다 |
| `aidememo_session_canvas` | `aidememo session canvas`를 실행하는 새 탭을 엽니다 |
| `aidememo_workspace` | 왼쪽 셸, 오른쪽 캔버스/보드로 65/35 분할 레이아웃을 엽니다 |
| `aidememo_tab_link` | 다른 Rex 탭을 연결하거나 기존 탭 연결을 해제합니다 |
| `aidememo_hosts` | 클러스터 역할 확인, `rex hosts` 프로브, `rex sync` 실행을 수행합니다 |
| `aidememo_prime_pane` | 현재 활성 에이전트 패인에 컨텍스트 로드 프롬프트 한 줄을 전송합니다 |

### 진단

Rex 패인 안에서 `aidememo doctor --json`을 실행하면 `"rex"` JSON 필드 아래에서 `REX_BLOCK` 감지, `~/.config/rex/init.lua` 설정, `rex.role`, `tab_isolation`, `window_id`, `linked_sources`, 호스트 수, 바인딩된 세션을 확인할 수 있습니다.

```bash
aidememo doctor --json
```
