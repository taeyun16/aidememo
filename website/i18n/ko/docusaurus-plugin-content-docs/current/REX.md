---
title: Rex 메모리 레이어
description: Rex 터미널 멀티플렉서 안에서 AideMemo를 로컬 우선 메모리 및 CAS 핸드오프 계층으로 사용합니다.
---

<p><img src="/img/aidememo-logo.png" alt="AideMemo logo" width="56" height="56" /> &nbsp;&nbsp; <img src="/img/rex-icon.png" alt="Rex terminal icon" width="56" height="56" /></p>

# Rex 메모리 레이어

[Rex](https://www.superlogical.com/rex)(`>= 1.0.1`)는 Lua 설정, 세션 복원(`OSC 7577`), 프로그램 상태 추적(`OSC 7501`), 멀티 호스트 SSH 포트 포워딩을 지원하는 프로그래머블 터미널 멀티플렉서입니다. AideMemo는 Rex와 결합해 로컬 우선 메모리 및 Compare-and-Swap(CAS) 핸드오프 포인터 계층으로 동작하며, 대화형 코딩 에이전트와 워커 패인이 탭 격리를 유지한 채 프로젝트 컨텍스트를 공유하도록 합니다.

이 문서의 패인 관찰기, 검토 큐, 선택 프로젝트 공유는 v0.2.2 태그 이후 이 체크아웃에 추가됐습니다. 체크아웃에서 빌드해도 버전 번호가 같을 수 있습니다. 설치 전에 `aidememo rex --help`에서 `memory`와 `share`가 모두 보이는지 확인하세요.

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

`aidememo rex setup --force`는 다음 네 단계를 수행합니다.

1. **Rex Lua 통합**: `~/.config/rex/aidememo.lua`와 `~/.config/rex/aidememo-events.lua`를 설치하고, `~/.config/rex/init.lua`에 `require("aidememo")`를 삽입한 뒤 `rex config check`를 실행합니다.
2. **전역 WAL 저장소 승격**: 별도 지정이 없는 기본 저장소를 `~/.aidememo/store.sqlite`로 승격하고 `~/.aidememo/config.toml`에 `store.lock_retry_ms = 5000`을 설정해, 여러 탭의 CLI/MCP 호출자가 하나의 WAL 데이터베이스를 공유하고 잠금 경합 시 재시도하게 합니다(기존 `store.path`를 유지하려면 `--keep-store` 사용).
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

### 업그레이드 후 기존 연결 확인

작업 중인 에이전트 창에서도 **AideMemo: View Pane Memory**로 현재 프로젝트나 탭의 기억을 조회할 수 있습니다. 이 메뉴는 터미널에 입력을 보내지 않습니다. **Prime Current Agent Pane**은 에이전트에게 한 줄짜리 프롬프트를 보냅니다. MCP 설정을 새로 적용하려면 클라이언트의 재연결 기능을 사용하세요.

**AideMemo: Check Agent MCP**는 현재 Mac의 Codex 또는 Claude 창에서 사용합니다. **View Pane Memory**에서도 열 수 있습니다. 관찰기를 시작한 뒤 작업 중이던 창이 유휴 상태로 바뀌면 macOS에서 실행 파일이 다르거나 직계 자식이 보이지 않을 때만 알림을 요청합니다. 같은 프로세스에서 같은 상태가 계속되면 반복하지 않습니다. 이미 유휴 상태인 창은 직접 확인하세요. 알림 표시는 macOS 설정에 따라 달라집니다.

```bash
aidememo rex memory start
aidememo --json rex memory connections
aidememo rex memory connections --alerts off
aidememo rex memory connections --alerts on
```

알림 설정은 이 기기의 해당 저장소를 쓰는 모든 창에 적용됩니다. `current`는 실행 파일이 일치한다는 뜻입니다. `unobserved`는 직계 자식이 보이지 않는 경우로, 데몬을 사용하는 창에서는 정상일 수 있습니다. 실행 파일만으로 MCP 응답 여부는 알 수 없습니다.

`ready`가 참이면 메뉴를 열 때 프로세스와 유휴 상태를 다시 확인합니다. 새 연결이 필요하면 작업 완료와 임시 입력 저장을 확인하고 에이전트만 정상 종료하세요. 같은 폴더와 계정에서 원래 실행 명령에 Codex는 `resume`, Claude는 `--resume`을 붙여 원래 대화를 선택하세요. Claude의 신뢰된 재개 기록이 현재 프로세스와 폴더에 일치할 때만 대화 ID를 표시합니다. Rex는 입력을 보내거나 창을 닫지 않습니다. 재개 후 메뉴와 실제 기억 조회로 확인하세요.

로컬 저장소에서 탭 격리를 사용한다면 팔레트를 다시 불러온 뒤 저장소 체크아웃에서 다음 명령을 실행하세요. 두 번째 명령에는 Python 3.9 이상이 필요합니다.

```bash
aidememo mcp --shared status
python3 scripts/rex-connections.py --json
```

각 행은 팔레트가 인식한 세션과 창을 Rex 정보와 대조한 결과입니다. 같은 패인, 디렉터리, 저장소로 새 stdio 연결을 열어 수신함을 조회합니다. 임시 읽기 전용 계정 힌트로 출처의 자동 선택을 확인하며 오프라인으로 실행합니다. 대화 내용, 할당된 작업의 본문, 기억의 원문은 출력하지 않습니다.

macOS와 Linux에서 `direct`는 에이전트의 직계 AideMemo 자식 프로세스가 실행 중인 파일과 설치된 CLI의 장치 번호 및 inode를 비교합니다. `different`는 이전 바이너리나 다른 설치본일 수 있고, `unknown`은 파일을 식별하지 못했다는 뜻입니다. 빈 배열은 직계 자식이 관찰되지 않은 경우로 데몬 클라이언트에서는 정상일 수 있습니다. 새 연결 검사만으로 기존 클라이언트의 환경과 승인 상태까지 확인할 수는 없습니다. 터미널이 없거나 검사에 실패하거나 실행 파일이 다르면 종료 코드 1을 반환합니다.

`--all-processes --json`을 추가하면 데스크톱과 백그라운드 클라이언트, 공유 워커와 관찰기도 검사합니다. 보고서에는 `panes`, `processes`와 집계 결과인 `images`, `probes`가 들어 있습니다. 블록이 null이면 부모 프로세스를 포그라운드 패인에서 찾지 못한 것입니다. 프로세스 이름만으로는 실행 중인 하위 명령을 알 수 없으므로 재시작 전에 소유자를 확인하세요. 두 프로세스 검사 모드는 모두 식별할 수 없는 실행 파일을 `unknown`으로 표시하며, 식별 불가 또는 불일치 시 종료 코드 1을 반환합니다.

`python3 scripts/rex-connections.py --processes-only`로 Rex 호출과 저장소 접근, 캐시 집계 없이 실행 파일만 확인할 수 있습니다. macOS에서는 lsof를 한 번 실행합니다.

공유 워커를 사용한다면 `aidememo mcp --shared restart`로 워커를 갱신하세요. 각 에이전트는 수신함 기본값을 포함한 stdio 프로세스를 따로 유지합니다. 클라이언트가 지원하면 MCP 설정을 다시 불러오세요. 그렇지 않으면 작업 완료 후 초안을 보존하고 원래 프로필과 디렉터리에서 같은 대화를 재개하세요. Regent 등 연동 서버를 설정하는 Rex 셸 함수도 원래 실행 방법에 포함됩니다. 프로세스 인자만 복사하면 실행 시 주입되는 자격 증명이 누락될 수 있습니다. 이전 클라이언트에서는 `aidememo_handoff_inbox`의 `list`와 `outbox`에 `actor_id`와 `source_id`를 직접 지정할 수 있습니다.

### Unix의 로컬 패인 메모리

처음에는 `aidememo rex setup --memory`를 사용하세요. 이미 설정된 호스트에서는 `aidememo rex memory start`로 에이전트 설정을 유지한 채 관찰기를 시작합니다. 팔레트까지 갱신하려면 Lua 파일에 직접 추가한 설정을 확인한 뒤 `aidememo rex setup --memory --no-agents --force`를 실행하세요.

```bash
aidememo rex setup --memory --no-agents --print
aidememo rex memory start
aidememo --json rex memory status
aidememo --json rex memory context
aidememo rex memory stop
```

저장소마다 관찰기 하나가 `rex do --all`로 내장 Lua 스크립트를 실행합니다. 현재 OS 사용자의 로컬 터미널 프로세스 변경을 추적하고 5초마다 열린 패인을 재검사합니다. 로컬 Rex Unix 소켓에 접근할 수 있어야 합니다. 프로세스 메타데이터만 읽고 패인에 입력은 보내지 않습니다. 이벤트 연결이 끊기면 재연결합니다. 포그라운드 진단이나 사용자별 서비스 관리자에는 `aidememo rex memory run`을 사용하세요. 백그라운드 시작 명령은 로그인 서비스를 설치하지 않으므로 재부팅하거나 실행 파일을 교체하면 관찰기를 다시 시작하세요.

로컬 터미널에서 **AideMemo: View Pane Memory**를 열어 확인하세요. Codex와 Claude는 이미 승인한 SessionStart 훅을 사용할 수 있습니다. 다른 에이전트도 해당 패인에서 `aidememo rex memory context`를 실행하면 됩니다. 관찰기는 모델에 임의로 프롬프트를 보내지 않으며 기존 MCP 도구도 계속 사용할 수 있습니다.

관찰기는 패인마다 현재 유효한 기록의 미리보기를 최대 3개까지 메모리에 보관합니다. 훅은 저장소, 호스트, 세션, 창, 블록, 정규화한 작업 경로, 읽기 출처, SQLite 데이터 버전을 확인합니다. 캐시가 맞지 않거나 관찰기가 중지된 경우 직접 조회합니다. 계정별 인수인계는 항상 직접 조회합니다. JSON 결과의 `memory_cache_hit`로 캐시 사용 여부를 확인하세요. 통계는 프로세스와 요청을 집계하며 원문을 기록하지 않습니다. 모델이 결과를 활용했는지는 알 수 없습니다.

상태 JSON의 `sessions`는 Rex 세션 ID를 키로 사용합니다. 정상적인 스캔에서 해당 패인이 모두 사라지면 세션 행도 사라집니다. 에이전트 집계는 관찰기를 재시작할 때까지 유지됩니다. 미리보기가 있는 캐시 응답 `nonempty_hits`와 없는 응답 `empty_hits`의 합이 `hits`입니다. `miss_reasons`는 오래된 스냅샷, 처음 본 패인, 탭 이동, 디렉터리 변경, 출처 변경과 저장소 변경을 구분합니다. 캐시를 쓰지 못해도 직접 조회한 결과를 받을 수 있습니다. 직접 호출한 MCP와 관찰기에 도달하지 않은 요청은 집계에서 빠집니다. SessionStart는 관찰일을 UTC로 표시하고, 관찰일이 없으면 생성일을 사용합니다.

같은 프로젝트의 로컬 체크아웃을 추가하려면 `--worktree`를 반복하세요. 별도 저장소에는 서로 다른 프로젝트 이름을 쓰세요. 같은 메모리 저장소에서 경로가 일치하는 가장 깊은 등록 디렉터리가 우선합니다. 기존 세션 바인딩과 탭 연결은 유지됩니다.

```bash
aidememo project create app --path "$HOME/.aidememo/store.sqlite" \
  --workspace "$HOME/lab/app" --worktree "$HOME/lab/app-review"
aidememo project show app
```

검토할 요약은 인자로 전달하거나 표준 입력으로 최대 8192바이트까지 보낼 수 있습니다. 쓰기 개인정보 보호 정책을 적용한 뒤 `~/.aidememo/rex-memory` 아래 전용 디렉터리에 보관합니다. 저장소와 기본 쓰기 출처가 모두 같아야 검토할 수 있습니다. 승인 시 제안에 기록된 작성자 ID가 있으면 사용합니다. 자동 제안은 기본적으로 꺼져 있습니다.

```bash
printf '%s\n' 'Lesson: check the migration before deploying.' | aidememo rex memory suggest --type lesson
aidememo rex memory pending
aidememo rex memory approve ID
# To reject a different suggestion
aidememo rex memory discard ID
```

**View Pane Memory**에서 현재 기록 수를 선택하면 **Memory Audit**이 열립니다. Unix에서는 `aidememo --json rex memory audit`로 같은 집계를 확인합니다. 다른 읽기 범위를 연결해도 기본 쓰기 출처만 집계합니다. 출처가 선택된 경위, 교체된 기록 수, 현재 기록 중 고정된 수와 작성자·근거가 있는 수, 검토 대기 건수를 표시합니다. 집계는 필드가 채워졌는지만 확인합니다. 결정을 적용하기 전에 해당 근거를 직접 확인하세요.

검토한 문서나 커밋은 **Review Memory… → Save with reference…** 또는 `aidememo rex memory approve --source docs/adr.md#utc ID`로 첨부합니다. 새 기록을 이 Mac에만 보관하려면 `--local-only`를 추가합니다. 선택한 프로젝트 공유에서는 근거 필드가 로컬에 남습니다. 제안할 때 `AIDEMEMO_ACTOR_ID`를 설정하면 승인 후에도 해당 작성자와 관찰 시점이 유지됩니다. 같은 본문에 다른 근거가 이미 있으면 제안을 대기 상태로 남깁니다. 자동 수집은 `**Lesson:**`와 `**교훈:**`처럼 굵은 표지를 인식하며, 같은 출처에 이미 저장된 본문은 교체된 기록까지 포함해 건너뜁니다.

결정·교훈·오류 바로 다음 줄에 일반 텍스트로 `Source:` 또는 `근거:`를 쓰면 근거를 자동으로 연결합니다. `docs/adr.md#utc` 같은 문서나 코드의 상대 경로 또는 16진수 커밋 ID를 사용합니다. 훅은 해당 파일을 열지 않습니다. 승인 전에 근거를 확인하세요. 정정할 때는 **Replace reference…**를 선택하거나 승인 명령에 `--source`를 지정합니다. 등록한 Git 작업 폴더와 현재 출처가 일치하면 제안 시점의 커밋도 표시합니다. 직접 검토한 뒤 **Use captured commit…**으로 선택한 경우에만 그 커밋을 근거로 저장합니다.

### 검증된 교훈을 다음 세션에 전달하기

로컬 Unix Rex의 stdio 클라이언트는 공통 도구 29개와 함께 `aidememo_memory_suggest`를 제공합니다. 검증된 결과가 있을 때 한 줄의 `summary`(UTF-8 최대 1024바이트), `fact_type`(decision, lesson, error, convention, pattern), 선택 사항인 `source`(확인한 파일의 상대 경로나 커밋)를 전달하세요. 로컬 클라이언트가 쓰기 범위와 작성자를 정합니다. HTTP, Primary 전달, 공유 워커에서는 이 도구를 처리하지 않습니다. 최종 답변 표식이나 종료 훅이 없어도 됩니다. 이전 클라이언트에서는 같은 범위인지 확인한 뒤 CLI를 쓰세요.

```bash
aidememo rex memory suggest --type lesson --source docs/REX.md "Verify the agent is still idle before showing resume steps."
aidememo --json rex memory audit
aidememo rex memory promote --to PROJECT FACT_ID
```

CLI, MCP, 종료 훅은 동일한 본문의 중복, 비밀키 형식과 범위별 50건 제한을 함께 검사합니다. 직접 제안 결과는 `queued`(신규), `duplicate`(검토 대기 중), `known`(이미 저장 또는 교체), `full`(대기열 한도) 중 하나입니다. 자동 승인되지 않습니다. macOS에서 관찰기가 같은 창의 작업 시작과 유휴 전환을 확인하면 새 대기 건수를 턴 종료 알림에 합칩니다.

**Review Memory**에서 근거를 확인하고 로컬 보관 또는 프로젝트 저장을 선택합니다. **View Pane Memory**에서 탭 전용 기억 한 건을 같은 저장소의 등록 프로젝트에 제안할 수 있습니다. 원본은 유지되며 비공개·로컬 전용·교체된 기록은 제외됩니다. 대상 프로젝트에서 다시 검토하세요. **Memory Audit**의 `review`는 집계를 시작한 이후 이 기기의 제안 처리 횟수입니다. `ratings`는 현재 기록에 대한 검색 세션별 명시적 평가입니다. 단순 조회는 평가로 집계하지 않습니다.

### Stop 훅 제안 검토와 로컬 수신함 프로필

Unix에서 설치된 실행 파일로 프로필 변경 내용을 먼저 확인하세요. 훅은 실행 파일과 저장소를 지정하며 해당 프로필을 사용하는 로컬 Rex 패인에 적용됩니다. 최종 응답을 대화 안에만 보관해야 하는 프로필에서는 켜지 마세요. 제거할 때도 같은 실행 파일과 저장소를 사용합니다. 기존 훅은 유지합니다.

```bash
aidememo rex memory hook --agent codex --print
aidememo rex memory hook --agent codex
# Alternatively choose --agent claude
aidememo rex memory pending
aidememo rex memory approve ID
aidememo rex memory hook --agent codex --remove
```

이 명령은 표준 입력으로 받은 Stop 이벤트만 읽고 대화 기록 경로를 열지 않습니다. 클라이언트가 `last_assistant_message`를 생략하면 제안이 생성되지 않습니다. 최종 답변에서 오래 기억할 내용을 `Decision:`, `Lesson:`, `Error:`로 시작하는 한 줄에 적으세요. 한국어 표지 `결정`, `교훈`, `오류`도 인식합니다. 코드 블록 안의 예제, 알려진 인증 정보 접두사가 포함된 줄, 같은 저장소와 출처에서 이미 대기 중인 요약은 건너뜁니다. 입력 한도는 64 KiB이며 한 이벤트에서 최대 1024바이트인 제안 3개까지, 범위별 자동 제안은 최대 50개까지 대기할 수 있습니다. 설정된 개인정보 보호 필터가 적용됩니다. 각 제안을 검토한 후 승인하세요. 훅은 실패한 MCP 호출을 재실행하지 않습니다.

로컬 Rex stdio에서 작성자 별칭을 따로 정하지 않으면 MCP 설치기가 `~/.codex2`, `~/.claude` 같은 표준 프로필에 `AIDEMEMO_INBOX_ACTOR`를 설정합니다. 각각 `codex2`, `claude`로 해석합니다. 기존 환경은 MCP 항목을 다시 설치하면 반영됩니다. 이 힌트는 범위가 지정된 수신함과 발신함 조회에만 쓰입니다. 직접 지정한 계정 또는 `AIDEMEMO_ACTOR_ID`가 우선합니다. 사용자 정의 프로필과 인수인계 상태 변경에는 `--actor-id`를 사용하세요.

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

`rex.tab_isolation = true`(기본값)일 때 각 Rex 탭(`window_id`)은 `~/.aidememo/rex-sessions.json`에 `host_id::window_id` 키로 기록되며 기본 쓰기 범위는 `rex-tab:<window_id>`입니다. 바인딩된 `aidememo_session_id`나 연결된 출처가 없으면 같은 저장소에서 일치하는 가장 깊은 작업 폴더나 워크트리의 프로젝트를 `source_id`로 씁니다. 따라서 같은 탭의 패인들도 작업 폴더에 따라 서로 다른 프로젝트를 사용할 수 있습니다. 명시적으로 지정한 출처가 우선합니다.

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

### 신뢰하는 두 머신에서 선택한 프로젝트 공유하기

로컬 터미널에서 **AideMemo: View Pane Memory**를 열고 공유 상태 행을 선택하세요. **Project Sharing…**에서 현재 프로젝트, 역할, 양쪽이 선택한 프로젝트, 마지막 교환 시점과 일시정지 기능을 확인할 수 있습니다. 클라이언트에는 **Sync selected projects now**도 표시됩니다. **Review Memory…**는 현재 쓰기 범위의 제안만 보여 줍니다. 공유 프로젝트에서 제안을 승인하거나 **Remember Fact…**로 새 기록을 저장할 때 **Keep on this Mac**을 선택하면 해당 기록을 프로젝트 공유에서 제외합니다. 이미 전송한 사본은 그대로 남습니다.

각 머신은 자체 SQLite 저장소, MCP, 검토 큐, 로컬 Rex 역할을 유지합니다. 프로젝트 공유는 별도로 실행됩니다. 본인이 관리하는 두 계정 사이에서 신뢰할 수 있는 Rex 연결을 사용하세요. 통신은 Rex 연결과 `~/.aidememo/rex-share` 아래의 전용 Unix 소켓을 사용합니다. 해당 계정 권한으로 실행되는 다른 프로세스도 소켓에 접근할 수 있습니다. HTTP 서버를 따로 열 필요는 없습니다.

먼저 양쪽에서 `aidememo project list`를 실행하세요. 각 머신의 작업 폴더와 기존 저장소 경로를 지정해 동일한 프로젝트 이름을 등록합니다. 이미 같은 이름과 경로로 등록돼 있으면 생략하세요. 다음 예제는 기본 저장소를 사용합니다.

```bash
aidememo project create example --workspace "$HOME/src/example" --path "$HOME/.aidememo/store.sqlite"
```

클라이언트에서 허용할 프로젝트를 지정하고 서비스를 시작합니다. macOS에서는 저장소 체크아웃에서 설치 스크립트를 실행합니다. `--apply`를 빼면 변경 사항만 미리 확인합니다.

```bash
aidememo rex share setup --role client --source example
python3 scripts/rex-share-launchd.py --apply
```

Primary에서는 클라이언트의 Rex 호스트 이름과 해당 머신에 이미 존재하는 세션을 지정합니다. 재시작 후에도 해당 세션을 유지해야 합니다.

```bash
aidememo rex share setup --role primary --source example
python3 scripts/rex-share-launchd.py --peer laptop --session Memory --apply
```

사용자별 서비스는 로그인할 때 시작하며 종료되면 재시도합니다. Unix에서 수동으로 실행하려면 양쪽에서 `aidememo rex share run`을 실행하고 Primary의 별도 터미널에서 다음 역방향 터널을 유지하세요.

```bash
rex -S laptop --autostart=false forward new -s Memory -R "~/.aidememo/rex-share/peer.sock:$HOME/.aidememo/rex-share/primary.sock"
```

허용할 프로젝트마다 `--source`를 반복하세요. 설정을 다시 실행하면 목록이 교체되고 일시정지 상태는 유지됩니다. 연결을 협상할 때 클라이언트가 선택한 이름 목록을 Primary로 보냅니다. 양쪽 이름이 정확히 일치하는 프로젝트만 기록을 교환합니다. 기본 대상은 기존 기록과 새 기록 중 현재 유효한 결정, 교훈, 규칙입니다. 양쪽 모두 `--include-notes`를 지정하면 일반 메모, 주장, 패턴, 오류도 포함됩니다. 프로젝트 이름, 유형, 본문, 관찰 시각을 보내므로 본문에 민감한 내용이 있는지 확인하세요. 알려진 비밀키 접두사를 포함한 기록, private·local-only·no-share 태그가 붙은 기록, 상대에게 받은 기록, 16 KiB를 넘는 본문은 제외합니다. 메시지 크기 한도는 4 MiB입니다.

클라이언트는 30초마다 다시 시도합니다. 공유 대상이 바뀌면 해당 목록의 스냅샷을 보냅니다. 수신 측은 중복을 제거하고 새 기록에 `rex-shared` 태그를 붙입니다. 전송 개수에는 중복 기록도 포함됩니다. 편집한 내용은 새 기록으로 추가될 수 있습니다. 삭제, 고정 상태, 근거, 검토 큐와 인수인계는 전파되지 않습니다. 불필요한 사본은 각 머신에서 따로 삭제하세요.

양쪽에서 교체 기능을 지원하면 새로 가져온 사본에 버전 태그가 붙습니다. 원본을 작성한 쪽에서 `aidememo fact supersede OLD NEW`를 실행하면 다음 교환 때 변경되지 않은 사본을 같은 프로젝트의 후속 기록에 연결합니다. 새 본문과 함께 이전에 전송한 버전의 지문만 보냅니다. 오프라인 동안 여러 차례 바뀌었다면 공유 가능한 중간 기록을 건너뜁니다. 중간에 비공개 또는 공유 제외 기록이 있으면 연결하지 않습니다. 로컬 원본, 편집하거나 고정한 사본, 구버전에서 가져온 기록, 현지 기록과 중복되는 항목은 직접 검토해야 합니다. **Project Sharing…** 또는 `aidememo --json rex share status`에서 `replacements`는 양쪽의 지원 여부를, `superseded`는 마지막 교환 때 이 기기에서 연결한 교체 건수를 보여 줍니다.

```bash
aidememo --json rex share status
aidememo rex share sync                  # client only
aidememo rex share pause                 # all selected projects on this machine
aidememo rex share resume
aidememo rex memory approve --local-only ID
python3 scripts/rex-share-launchd.py --remove --apply  # run on each Mac to unload jobs
```

현재 프로젝트의 연결은 `running`, `matched`, `recent_exchange`로 확인합니다. 마지막 항목은 공유가 일시정지되지 않았고 최근 90초 안에 교환이 있었는지 나타냅니다. 오래됐다면 양쪽 서비스, 일시정지 상태, 프로젝트 이름과 원격 세션을 확인하고 `rex -S laptop forward ls --json`으로 터널을 점검하세요. 오프라인에서도 로컬 조회와 기록은 가능합니다. 자동 실행 서비스를 제거해도 설정과 저장된 기록은 유지됩니다.

### 전체 저장소 클러스터

`aidememo rex sync`는 모든 출처의 변경 사항을 양방향으로 전송합니다. 위에서 설명한 프로젝트 필터와 로컬 전용 태그는 `rex share`에만 적용됩니다. 양쪽 호스트가 모든 출처에 접근해도 되는 경우에만 다음 명령을 사용하세요. 클라이언트가 합류하기 전에 생성된 토큰 파일을 클라이언트의 지정 경로에 안전하게 전달하세요.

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

### 팔레트에서 대상 터미널 고르기

각 메뉴는 호출한 터미널을 기준으로 동작합니다. 전체 화면 에이전트가 셸 경로를 알리지 않은 경우에도 포그라운드 프로세스의 작업 폴더로 프로젝트를 찾습니다. Rex에서 대상 정보가 누락되면 세션, 에이전트, 작업 폴더, 블록 ID 끝자리를 확인하고 터미널을 고르세요. 취소하면 아무 작업도 하지 않습니다. 선택할 터미널이 없으면 프로젝트에서 셸을 여세요. 터미널에서 현재 패인을 지정해 화면 입력 없이 조회할 수도 있습니다.

```bash
rex do -s "$REX_BLOCK" -b "$REX_BLOCK" aidememo_pane_context json=true --json
```

데스크톱에서 등록된 Rex 원격 호스트에 연결한 경우 **View Pane Memory**, **Project Sharing…**, **Review Memory…**에서 원격 기억의 미리보기, 공유 상태, 검토 대기 개수를 조회할 수 있습니다. 원격 조회는 읽기 전용입니다. 승인이나 설정 변경은 해당 터미널이 실행되는 머신에서 진행하세요. 양쪽 모두 최신 플러그인이 필요합니다. 원격 호스트를 찾지 못하면 작업을 중단해 로컬 저장소에 잘못 기록되는 일을 방지합니다.

### Lua 팔레트 액션

`~/.config/rex/aidememo.lua`는 12개의 Rex 커맨드 팔레트 액션을 등록하며 모든 호출에 `REX_BLOCK`을 전달합니다.

| 액션 이름 | 용도 |
|---|---|
| `aidememo_search` | 검색어를 입력받아 `aidememo search`를 실행하고 선택한 팩트를 엽니다 |
| `aidememo_remember` | 팩트 타입을 고르고 지속 가능한 팩트를 기록합니다 |
| `aidememo_handoff_board` | `ready`, `in_progress`, `attention`, `returned` 상태의 핸드오프를 탐색합니다 |
| `aidememo_session_canvas` | 바인딩된 세션이나 현재 범위에서 선택한 세션의 `aidememo session canvas`를 새 탭에서 엽니다 |
| `aidememo_workspace` | 왼쪽 셸, 오른쪽 캔버스/보드로 65/35 분할 레이아웃을 엽니다 |
| `aidememo_tab_link` | 다른 Rex 탭을 연결하거나 기존 탭 연결을 해제합니다 |
| `aidememo_hosts` | 클러스터 역할 확인, `rex hosts` 프로브, `rex sync` 실행을 수행합니다 |
| `aidememo_agent_mcp` | 로컬 에이전트의 MCP 실행 파일을 확인하고 턴 종료 후 재개 방법을 봅니다 |
| `aidememo_pane_context` | 현재 패인의 최근 기억과 대기 중인 인수인계를 확인합니다 |
| `aidememo_project_share` | 프로젝트 공유 상태를 확인하고 일시정지, 재개, 수동 동기화를 실행합니다 |
| `aidememo_review_memory` | 제안을 검토한 뒤 선택한 항목을 저장하거나 버립니다 |
| `aidememo_prime_pane` | 현재 활성 에이전트 패인에 컨텍스트 로드 프롬프트 한 줄을 전송합니다 |

### 진단

Rex 패인 안에서 `aidememo doctor --json`을 실행하면 `"rex"` JSON 필드 아래에서 `REX_BLOCK` 감지, `~/.config/rex/init.lua` 설정, `rex.role`, `tab_isolation`, `window_id`, `linked_sources`, 호스트 수, 바인딩된 세션을 확인할 수 있습니다.

```bash
aidememo doctor --json
```
