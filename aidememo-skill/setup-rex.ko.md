---
kind: doc
title: Rex 터미널용 AideMemo 설치
---

# Rex에서 AideMemo 사용하기

<p>
  <img src="../website/static/img/aidememo-logo.png" alt="AideMemo logo" width="48" height="48">
  <img src="../website/static/img/rex-icon.png" alt="Rex logo" width="48" height="48">
</p>

[English](setup-rex.md)

[Rex](https://www.superlogical.com/rex) (`>= 1.0.1`)는 Lua 설정, 세션 복원
(`OSC 7577`), 프로그램 상태 보고(`OSC 7501`), `rex` CLI를 통한 라이브 패인
제어를 지원하는 프로그래머블 터미널입니다. Rex와 AideMemo를 함께 사용하면 여러
코딩 에이전트가 병렬 패인에서 작업하면서 하나의 공유 메모리 store와 감사 가능한
핸드오프 원장을 공유할 수 있습니다.

## 사전 준비

```bash
cargo install --path crates/aidememo-cli
rex --version
aidememo --version
```

`aidememo`와 `rex`가 모두 `PATH`에 있어야 합니다. Rex 패인 내부에서는 Rex가
`$REX_BIN_DIR`을 `PATH`에 추가하고 `REX_BLOCK`, `REX_SERVER` 환경 변수를
설정합니다.

## 1. 원클릭 Rex 및 에이전트 자동 부트스트랩 (`aidememo rex setup`)

다음 명령 한 줄이면 새로 여는 패인과 이미 열려 있는 Rex 패인 모두가 별도 설정 없이 AideMemo를 바로 사용할 수 있게 구성됩니다.

```bash
aidememo rex setup --force
```

이 명령은 다음을 한 번에 처리합니다:
1. `~/.config/rex/aidememo.lua`, `aidememo-events.lua`를 설치하고 `init.lua`에 `require("aidememo")`를 등록합니다.
2. 별도 저장소 지정이 없는 기본 `store.path`를 호스트 공용 `~/.aidememo/store.sqlite`로 승격(및 `store.lock_retry_ms = 5000`)해 모든 레포·탭의 CLI/MCP가 단일 SQLite WAL 원장을 공유하면서 탭별(`rex-tab:<window_id>`)로 자동 격리되도록 맞춥니다.
3. 설치된 에이전트(`claude`, `codex`, `cursor`, `opencode`, `antigravity`, `pi` 등)를 감지해 번들 스킬(`~/.agents/skills/aidememo` 포함), 전역 MCP(`claude`는 `-s user`), 그리고 Claude Code / Codex용 `SessionStart` 훅(`aidememo rex session-start`)을 일괄 등록합니다.

이미 열린 창에서는 **View Pane Memory**로 현재 기억을 확인하세요. **Prime Current Agent Pane**은 에이전트에게 프롬프트를 보냅니다. MCP 설정을 새로 적용할 때는 클라이언트의 재연결 기능을 사용하세요.

**Review Memory…**에서 제안을 검토하고 **Project Sharing…**에서 두 머신의 공유 상태를 확인합니다. 선택한 프로젝트만 교환하려면 클라이언트에서 `aidememo rex share sync`를 사용하세요. `aidememo rex sync`는 모든 출처의 변경 사항을 양방향으로 전송합니다. [설정 안내](../docs/REX.md)를 참고하세요.

설정 검증 및 리로드:

```bash
rex config check
rex config reload
```

이제 커맨드 팔레트에 12개 액션(`aidememo_search`, `aidememo_remember`,
`aidememo_handoff_board`, `aidememo_session_canvas`, `aidememo_workspace`,
`aidememo_tab_link`, `aidememo_hosts`, `aidememo_pane_context`, `aidememo_agent_mcp`,
`aidememo_project_share`, `aidememo_review_memory`, `aidememo_prime_pane`)과
`watch`, `mcp-serve`, `pending review`용 `resume.trust.aidememo_*` 규칙이
등록됩니다. `aidememo.lua`는 팔레트 액션에서 `aidememo`를 실행할 때
`REX_BLOCK`을 전달해 현재 탭 스코프를 정확히 해석합니다.

모든 세션에서 `OSC 7501` 상태 알림을 받으려면 이벤트 스크립트를 실행합니다.

```bash
rex do ~/.config/rex/aidememo-events.lua --all
```

## 2. 멀티 에이전트 협업 패턴

### 패턴 A: 라이브 패인 협업 (`handoff send --rex-wake`)

Claude Code, Codex, Hermes 등 대화형 에이전트를 각각의 Rex 패인에 띄워 두고,
모두 같은 AideMemo store(`--store`)와 서로 다른 `--actor-id`를 사용하게 합니다.

1. 공유 tracked session 생성:

   ```bash
   eval "$(aidememo --store "$(pwd)/_meta/wiki.sqlite" session new --source-id project:my-app '기능 X 구현')"
   ```

2. 작업을 할당하고 대상 에이전트의 Rex 패인 깨우기:

   ```bash
   aidememo --store "$(pwd)/_meta/wiki.sqlite" handoff send reviewer \
     --focus "인증 변경 사항 리뷰 및 통합 테스트 실행" \
     --done-when "핵심 테스트 통과 및 리뷰 fact 기록" \
     --rex-wake \
     "$AIDEMEMO_SESSION_ID"
   ```

3. 깨어난 패인은 핸드오프 컨텍스트를 받아 수락(`aidememo handoff accept <handoff_id>`)한
   뒤, 결과 fact를 기록하고 반환(`aidememo handoff return --outcome succeeded --result-fact-id <id> <handoff_id>`)합니다.

### 패턴 B: 순수 Rust 오케스트레이션 (`handoff run --via rex`)

수동 패인 조작 없이 AideMemo가 Rex 패인·분할 화면 안에서 일회성 워커를 직접
구동하도록 하려면:

```bash
aidememo --store "$(pwd)/_meta/wiki.sqlite" handoff run --via rex codex-two --next
```

AideMemo가 등록된 에이전트 프로필(`aidememo agent add ...`)을 Rex 패인에서
실행하고 진행 상태를 추적해 핸드오프 원장에 결과를 기록합니다.

## 3. Git Worktree 격리

여러 에이전트가 병렬 Rex 패인에서 같은 저장소를 수정할 때는 각 패인에 별도의
`git worktree`를 할당하고 **AideMemo store만 하나로 공유**하세요.

```bash
git worktree add ../repo-worker-a -b feat/worker-a
git worktree add ../repo-worker-b -b feat/worker-b
```

- 모든 패인은 `--store`(또는 `AIDEMEMO_STORE`)를 동일한 절대 store 경로로
  지정하고 동시 쓰기 설정(`aidememo config set store.lock_retry_ms 5000`,
  동시 writer가 4개를 넘으면 `aidememo daemon start`)을 활성화합니다.
- 각 패인은 고유한 `--actor-id`(`codex:worker-a`, `claude:worker-b`)를
  사용해 작성자 출처(provenance)와 핸드오프 소유권을 명확히 구분합니다.

## 4. 터미널 프로토콜 (`OSC 7501` & `OSC 7577`)

- **프로그램 상태 (`OSC 7501`)**: `aidememo` 패인은 `app=aidememo`로
  `working`, `blocked`, `done`, `error` 상태를 보고합니다. Rex는 비활성 탭에
  스피너/배지를 표시하고 `aidememo-events.lua`로 `terminal.program_status_changed`
  이벤트를 전달합니다.
- **프로그램 재개 (`OSC 7577`)**: `aidememo.lua`는 `aidememo watch`,
  `aidememo mcp-serve`, `aidememo pending review`에 대한 `resume.trust`
  규칙을 등록해 Rex 재시작 후 자동 복원이 가능하게 합니다. `aidememo`가 외부
  CLI(`mcp-install`의 `claude mcp add` 등)를 실행할 때는 `OSC7577_TOKEN`을
  제거해 자식 프로세스가 부모 패인의 재개 보고를 위조하지 못하게 합니다.

## 5. Hot AideMemo -> Cold Canon (`session canvas`)

활성 Rex 세션에서는 AideMemo를 뜨거운 작업 메모리(hot memory)로 사용하고,
검증된 결론은 `session canvas`로 내보내 장기 문서(Cold Canon)로 승격합니다.

```bash
aidememo --store "$(pwd)/_meta/wiki.sqlite" session canvas --output docs/session-summary.md
```

Rex 안에서는 팔레트 액션 `AideMemo: Open Session Canvas`(또는 좌측 셸 + 우측
캔버스 65/35 분할인 `aidememo_workspace`)를 실행할 수 있습니다.

## 6. 4-티어 계층 토폴로지 (`rex sessions`, `rex tabs`, `rex move-tab`, `rex link`)

AideMemo는 Rex의 전체 4계층 **Host → Session(`work`, `Future`) → Tab(`window_id`) → Pane(`block_id`)** 구조를 추적합니다. `rex.tab_isolation = true`(기본값)일 때 각 Rex 탭(윈도우)은 `~/.aidememo/rex-sessions.json`에 `host_id::window_id` 키로 저장되며 기본 쓰기 네임스페이스 `rex-tab:<window_id>`를 갖습니다. 탭을 다른 세션으로 이동해도 작업 이력과 `source_id`가 끊기지 않고 `session_history` 계보가 자동 기록됩니다.

```bash
# 호스트 내 모든 Rex 세션(work, Future 등)과 세션별 전체 탭 목록 조회
aidememo rex sessions
aidememo rex tabs [--session Future]

# 실행 중인 탭을 다른 세션으로 이동하면서 기억·세션 계보 유지
aidememo rex move-tab "Build Tab" --to Future

# 다른 세션의 탭과 연결, 세션 전체 연결, 또는 그룹 연결
aidememo rex link "Future:Build Tab"
aidememo rex link --session Future
aidememo rex link --group team-sprint "Worker Tab"

# 연결 해제
aidememo rex unlink "Review Tab"
aidememo rex unlink --all
```

쓰기 작업은 항상 현재 탭의 기본 `source_id`에 귀속되며, 읽기 조회는 `|`로 연결된 탭 네임스페이스를 함께 조회합니다.

## 7. 멀티 호스트 클러스터 및 여유 호스트 핸드오프 (`rex hosts --probe`, `--rex-host auto`, `--rex-session`, `--with-patch`)

여러 Rex 호스트(예: 노트북 + 원격 빌드/GPU 머신)를 사용할 때는 **Primary / Client** 모드로 묶거나, 에이전트가 여유 리소스(CPU/RAM/패인 수)가 있는 호스트를 탐색해 핸드오프를 자동 오프로딩할 수 있습니다.

```bash
# 호스트 목록과 CPU 부하, 가용 RAM, 활성 패인 수 및 오프로딩 점수 프로브
aidememo rex hosts --probe

# 에이전트용 세션·호스트 자동 선택 핸드오프 + 미커밋 Git diff 동봉
aidememo handoff send reviewer \
  --rex-host auto --rex-session Future --rex-spawn window --with-patch \
  --focus "여유 호스트에서 통합 테스트 실행" \
  --done-when "테스트 전체 통과 및 결과 팩트 기록"

# Primary 승격 / Client 터널 합류 / 양방향 동기화 / 로컬 복귀
aidememo rex promote --port 3030 --rex-host primary-box
aidememo rex join --rex-host primary-box --port 3030 --tunnel --token-file ~/.aidememo/primary.token
aidememo rex sync
aidememo rex leave
```

MCP에서는 `aidememo_handoff_inbox`의 `action: "topology" | "hosts"`로 세션·탭·호스트 리소스를 조회하고, `aidememo_handoff`의 `rex_host: "auto"`, `rex_session`, `rex_tab`, `rex_wake`, `rex_spawn`, `with_patch` 옵션으로 세밀한 위임이 가능합니다. Rex 안에서는 팔레트 액션 `aidememo_tab_link`·`aidememo_hosts`를 사용할 수 있습니다.

## 8. `aidememo doctor`로 상태 확인

```bash
aidememo doctor
aidememo --json doctor
```

Rex 패인 내부 또는 `~/.config/rex/init.lua`가 설정된 환경에서 실행하면
`doctor`가 Rex 패인 감지(`REX_BLOCK`), `init.lua` 구성 여부, `rex.role`,
`tab_isolation`, `window_id`, `linked_sources`, 호스트 수, 바인딩된 Rex
세션 수를 `"rex"` JSON 필드와 별도 출력 섹션으로 보여줍니다.
