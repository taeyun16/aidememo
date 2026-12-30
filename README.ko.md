<div align="center">
  <p>
    <a href="https://aidememo.taeyun.me"><img src="./website/static/img/aidememo-logo.png" alt="AideMemo logo" width="84" height="84"></a>
    &nbsp;&nbsp;&nbsp;
    <a href="https://www.superlogical.com/rex"><img src="./website/static/img/rex-icon.png" alt="Rex terminal icon" width="84" height="84"></a>
  </p>
  <h1 align="center">AideMemo</h1>
  <p><strong>Rex와 코딩 에이전트를 위한 로컬 우선 메모리 계층(Memory Layer).</strong></p>
  <p>
    하나의 Rust 바이너리. 하나의 임베디드 SQLite 3.51 WAL 저장소(FTS5 + JSONB + 선택형 HNSW). <a href="https://www.superlogical.com/rex">Rex</a> 터미널 토폴로지와 코딩 에이전트를 위해 타입 있는 팩트, 그래프 탐색, 시간 이력, CAS 핸드오프 포인터를 제공합니다.
  </p>
  <p>
    <a href="https://github.com/taeyun16/aidememo/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/taeyun16/aidememo/actions/workflows/ci.yml/badge.svg?branch=main"></a>
    <a href="./docs/REX.md"><img alt="Built for Rex 1.0+" src="https://img.shields.io/badge/built%20for-Rex%201.0%2B-111827?style=flat-square"></a>
    <a href="./Cargo.toml"><img alt="Rust 1.95+" src="https://img.shields.io/badge/rust-1.95%2B-f46623?logo=rust&style=flat-square"></a>
    <a href="#아키텍처"><img alt="SQLite 3.51 WAL + FTS5 + JSONB" src="https://img.shields.io/badge/SQLite%203.51-WAL%20%2B%20FTS5%20%2B%20JSONB-0284c7?style=flat-square"></a>
    <a href="./Cargo.toml"><img alt="라이선스: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-0f766e?style=flat-square"></a>
    <a href="#설치"><img alt="Cargo로 설치" src="https://img.shields.io/badge/install-cargo%20install-2563eb?style=flat-square"></a>
  </p>
  <p>
    <a href="./packages/aidememo-agent-sdk/README.md"><img alt="에이전트 SDK: Python" src="https://img.shields.io/badge/agent%20SDK-Python-0891b2?style=flat-square"></a>
    <a href="./AGENTS.md"><img alt="29 MCP tools (stdio + HTTP)" src="https://img.shields.io/badge/MCP-29%20tools%20(stdio%20%2B%20HTTP)-7c3aed?style=flat-square"></a>
    <a href="#아키텍처"><img alt="네이티브 바인딩: Python | Node" src="https://img.shields.io/badge/native%20bindings-Python%20%7C%20Node-0f766e?style=flat-square"></a>
    <a href="./docs/EVIDENCE.md"><img alt="측정된 에이전트 UX와 검색" src="https://img.shields.io/badge/measured-agent%20UX%20%2B%20retrieval-ca8a04?style=flat-square"></a>
    <a href="./COMPARE.md"><img alt="mem0 Graphiti Letta 비교" src="https://img.shields.io/badge/compare-mem0%20%7C%20Graphiti%20%7C%20Letta-475569?style=flat-square"></a>
  </p>
</div>

<p align="center">
  <a href="./README.md">English</a> | <strong>한국어</strong>
</p>

---

**AideMemo**(`aidememo`)는 [Rex](https://www.superlogical.com/rex)와 코딩 에이전트
(**Claude Code**, **Codex**, **Antigravity**, **Hermes**, **pi**, **Cursor**,
**OpenClaw**, **OpenCode**)를 위한 로컬 우선 **메모리 계층(Memory Layer)**입니다.
프로젝트 지식을 단일 임베디드 **SQLite 3.51 WAL** 파일에 엔티티·관계와 연결된 타입 있는
팩트로 저장하며, 대화 로그를 복사하지 않고 패인·계정·호스트 간에 작업을 깔끔하게
넘깁니다.

## 명확한 3계층 아키텍처

| 계층 | 구성 요소 | 역할 |
|---|---|---|
| **실행 평면 (Execution Plane)** | [**Rex**](https://www.superlogical.com/rex) (`>= 1.0.1`) | 4계층 토폴로지(`Host -> Session -> Tab -> Pane`), `OSC 7501` 상태 배지, `OSC 7577` 세션 복원, Lua 커맨드 팔레트(`plugins/rex`), 라이브 패인 깨우기(`rex send`). |
| **메모리 + 포인터 평면** | **AideMemo** (`aidememo`) | 임베디드 SQLite 3.51 WAL 저장소(`aidememo-core`), FTS5 BM25 + JSONB 분석 + 선택형 HNSW, 시간 유효성(`as_of` / `supersede`), CAS(compare-and-swap) 핸드오프 포인터. |
| **코딩 에이전트** | Claude Code, Codex, Antigravity, Hermes, pi, Cursor, OpenClaw, OpenCode | 29개 MCP 도구(stdio/HTTP), `aidememo-agent-sdk`(Python), CLI(47개 명령, 105개 하위 명령), 또는 Python/Node 네이티브 바인딩으로 메모리를 읽고 기록합니다. |

> **범위 경계:** 고수준 **플리트 제어(Fleet Control)**(큐, 리스, 재시도, 보드
> 정책)는 **AideMemo 위**에 위치합니다. 기본 메모리 루프는 **외부 LLM API**를
> 호출하지 않으며, 원격 추출·임베딩·리랭크 서비스는 명시적 선택 사항입니다.

## 원클릭 Rex 온보딩 (Zero-Config)

두 줄로 Rex와 호스트에 설치된 모든 코딩 에이전트를 즉시 연결합니다:

```bash
aidememo rex setup --force
rex config reload
```

`aidememo rex setup --force`는 `~/.config/rex/aidememo.lua`와
`aidememo-events.lua`를 설치하고, 기본 저장소를 `~/.aidememo/store.sqlite`
(SQLite 3.51 WAL, `store.lock_retry_ms = 5000`)로 승격하며, `$REX_BLOCK`을 통해
각 Rex 탭을 `rex-tab:<window_id>`로 격리하고 감지된 에이전트에 번들 스킬·MCP·
`SessionStart` 훅을 자동 설정합니다.

```bash
# Rex 4계층 토폴로지(Host -> Session -> Tab -> Pane) 조회 및 연결
aidememo rex sessions
aidememo rex tabs [--session Future]
aidememo rex move-tab "Build Tab" --to Future
aidememo rex link "Future:Build Tab"

# 라이브 Rex 패인으로 세션을 넘기거나 여유 호스트로 오프로드
aidememo handoff send reviewer --rex-wake --focus "Redis 패치 검토" --done-when "테스트 통과"
aidememo handoff run --via rex codex-two
aidememo rex hosts --probe
aidememo handoff send reviewer --rex-host auto --rex-session Future --rex-spawn window --with-patch \
  --focus "여유 호스트에서 통합 테스트 실행" --done-when "모든 테스트 통과 및 팩트 기록"
```

커맨드 팔레트, git worktree 격리, CAS claim 토큰, 멀티 호스트 클러스터 구성은
[Rex 통합 가이드](docs/REX.md) 및 [추적 작업 핸드오프](docs/HANDOFF.md)를 참고하세요.

### 같은 프로젝트의 탭에서 기억 공유하기

```bash
aidememo project create my-app --path "$HOME/.aidememo/store.sqlite" --workspace "$PWD"
```

CLI와 stdio MCP에서 출처를 지원하는 작업은 현재 경로를 포함하는 가장 깊은 작업 디렉터리와
저장소가 모두 일치하면 프로젝트 이름(`my-app`)을 출처로 씁니다. MCP는 프로젝트 안에서
시작하거나 `source_id`를 명시하세요. 명시한 출처, 환경 변수, 연결한 Rex 세션이 우선합니다.
기본 저장소는 바뀌지 않습니다. 고정한 기록이 있으면 Rex 시작 훅에 한 건과 최근 기록 최대 두 건을 표시합니다.
등록한 작업 디렉터리의 출처로 검색·질의·목록을 조회할 때는 현재 기록이 기본입니다.
교체된 기록도 보려면 MCP에서 `current_only: false`를 지정하세요.
`aidememo project remove my-app`으로 기록을 유지한 채 연결을 해제할 수 있습니다.

### 두 머신에서 프로젝트 기억 공유하기

현재 개발 버전에서 `aidememo rex --help`에 `memory`와 `share`가 있는지 확인하세요.
Rex의 **View Pane Memory**에서 현재 범위를 보고 **Review Memory…**에서 제안을 검토합니다.
**Project Sharing…** 또는 `aidememo rex share status`에서 최근 교환을 확인합니다.

[두 머신 설정](docs/REX.md#share-selected-projects-between-two-trusted-machines)을 마친 뒤
클라이언트의 `aidememo rex share sync`는 양쪽에서 선택한 프로젝트의 결정·교훈·규칙을 기본으로 교환합니다.
`aidememo rex sync`는 전체 저장소의 변경을 양방향으로 전송하며 프로젝트 필터를 적용하지 않습니다.

## 설치

SQLite가 기본 로컬 백엔드이며, 기본 바이너리는 번들 **SQLite 3.51 WAL**(FTS5 +
JSONB)을 포함해 별도 DB나 C++ 컴파일러 없이 실행됩니다:

```bash
# 사전 빌드 CLI와 MCP 서버 설치 (macOS / Linux, arm64 / x64)
curl -fsSL https://raw.githubusercontent.com/taeyun16/aidememo/main/scripts/install.sh | bash

# 또는 Cargo로 빌드 (MSRV 1.95; 선택 기능: --features s3 | --features fastembed)
cargo install aidememo-cli
cargo install --path crates/aidememo-cli
```

Python SDK와 네이티브 바인딩(`aidememo-python` / `aidememo-napi`)도 PyPI 및
npm에 배포되어 있습니다:

```bash
python -m pip install aidememo-agent-sdk
python -m pip install "aidememo-agent-sdk[binding]"
npm install aidememo-napi
```

> [`v0.2.2`](https://github.com/taeyun16/aidememo/releases/tag/v0.2.2) 태그 이후의
> [개발 중인 기능](CHANGELOG.md)은 이 체크아웃에서
> `cargo install --locked --path crates/aidememo-cli`로 설치하세요.
> 버전 번호가 같아도 제공하는 명령이 다를 수 있습니다.

## 빠른 시작 및 에이전트 설정

체크아웃에서 제로 토큰 데모를 실행하거나 기본 CLI를 바로 사용해 보세요:

```bash
scripts/demo-workflow.sh            # 임시 저장소 시드 후 티켓 컨텍스트 복구 검증

aidememo init ./my-wiki
aidememo fact add "Use Redis Cluster for cache HA" --type decision --entities Redis,Cache
aidememo query "Redis cache" --bm25-only
aidememo analytics stats            # SQLite 3.51 JSONB 팩트 분석
```

코드를 실행할 수 있는 에이전트는 `aidememo-agent-sdk`로 메모리를 조합합니다:

```python
from aidememo_agent import Memory

mem = Memory.open(source_id="research-alpha")
rows = mem.search_rows(["release preflight decisions", {"query": "lock retry lessons", "topic": "Shared store"}])
coverage = mem.coverage_by(rows, ["fact_type"])
mem.remember([{"content": "Lesson: source-scoped fanout keeps agents isolated.", "fact_type": "lesson", "entities": ["aidememo"]}])
```

| 에이전트 / 터미널 | 권장 설치 |
|---|---|
| **Rex Terminal** | `aidememo rex setup --force` + `rex config reload` (`plugins/rex`) |
| **Claude Code** | `plugins/claude` 플러그인 또는 `mcp-install --target claude` + `skill install --target claude` |
| **Codex** | `mcp-install --target codex` (격리된 `--codex-home` 프로필 지원) |
| **Antigravity** | `aidememo rex setup --force` 자동 감지 또는 `~/.agents/skills/aidememo` |
| **Hermes Agent** | `skill install --target hermes` + `mcp-install --target hermes`, 또는 `plugins/hermes` |
| **pi coding agent** | `skill install --target pi` (MCP 단계 불필요) |
| **Cursor / OpenClaw / OpenCode** | `mcp-install --target <agent>`, 지원 시 스킬 함께 설치 |

프로필 환경 변수와 문제 해결은 [`docs/CODING_AGENTS.md`](docs/CODING_AGENTS.md)를
참고하세요.

## 아키텍처

**`aidememo-core`는 모든 쓰기의 단일 정규 원본(SSOT)입니다.** 임베디드 **SQLite
3.51 WAL**(`hot.sqlite` + 선택형 cold 아카이브) 위에 FTS5 BM25, JSONB 분석, 파생
시맨틱 HNSW 벡터를 유지합니다.

```mermaid
flowchart TB
    subgraph access["Rex 실행 평면과 에이전트 진입점"]
        rex["Rex Terminal<br/>Host -> Session -> Tab -> Pane"]
        agent["Claude Code / Codex / Antigravity / Hermes / pi / Cursor / OpenClaw / OpenCode"]
        sdk["aidememo-agent-sdk"]
        mcp["MCP (29개 도구)<br/>stdio / HTTP"]
        cli["CLI<br/>query / search / rex / handoff"]
        bindings["Python / Node"]
        rex --> cli
        agent --> sdk
        agent --> mcp
    end

    subgraph default_path["기본 로컬 경로 - 외부 LLM API 없음"]
        core["aidememo-core"]
        write_path["타입 있는 쓰기<br/>그래프 + 생명주기 + CAS 핸드오프"]
        store[("SQLite 3.51 WAL<br/>FTS5 + JSONB")]
        bm25["BM25 lexical probe (FTS5)"]
        auto_gate{"어휘 증거가 강한가?"}
        semantic["Semantic HNSW<br/>model2vec 기본"]
        ranked["순위 팩트 / 컨텍스트"]
        core --> write_path --> store
        core --> bm25 --> auto_gate
        auto_gate -->|예| ranked
        auto_gate -->|약함 또는 CJK| semantic --> ranked
    end

    subgraph optional_models["선택형 로컬 모델 사이드카 - 별도 다운로드"]
        privacy_model["OpenAI Privacy Filter<br/>저장 전 교정 / 차단"]
        external_embed["외부 임베딩 provider<br/>TEI / lfm-sidecar / OpenAI"]
        external_rerank["외부 재랭커<br/>TEI / LFM ColBERT"]
    end

    sdk --> core
    mcp --> core
    cli --> core
    bindings --> core
    external_embed -. "선택형 embedding provider" .-> semantic
    external_rerank -. "선택형 rerank" .-> ranked
    privacy_model -. "저장 전 정책" .-> write_path
```

선택형 로컬 MLX 사이드카(`lfm-sidecar`, ColBERT 재랭킹, LoRA `fact_type_hint`,
MLX Privacy Filter)는 [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) 및
[`docs/OPERATIONS.md`](docs/OPERATIONS.md#pick-embedding-mode)에서 다룹니다.

| 구성 요소 | 경로 | 역할 |
|---|---|---|
| `aidememo-core` | `crates/aidememo-core` | SQLite 3.51 WAL 저장소, FTS5 BM25, JSONB 분석, HNSW, 그래프, CAS 핸드오프 원장 |
| `aidememo-cli` | `crates/aidememo-cli` | CLI(47개 명령, 105개 하위 명령), Rex 통합, stdio & HTTP MCP(29개 도구) |
| `aidememo-python` / `aidememo-napi` | `crates/aidememo-{python,napi}` | 인프로세스 Python(PyO3) 및 Node.js(N-API) 네이티브 바인딩 |
| `aidememo-agent-sdk` | `packages/aidememo-agent-sdk` | Python 조합 SDK(`Memory.open`, `search_rows`, handoff, `aidememo-worker-lane`) |
| `plugins/{rex,claude,hermes}` | `plugins/` | Rex Lua 모듈/이벤트, Claude Code 플러그인, Hermes Kanban 브리지 플러그인 |

## 문서 및 레퍼런스

전체 문서는 **`https://aidememo.taeyun.me/ko/`** ([English](https://aidememo.taeyun.me/) / [`website/`](website/))에서
제공됩니다.

| 주제 | 가이드 |
|---|---|
| Rex 4계층 토폴로지 & 동기화 | [`docs/REX.md`](docs/REX.md), [`aidememo-skill/setup-rex.ko.md`](aidememo-skill/setup-rex.ko.md) |
| 추적 핸드오프 & 멀티 프로필 | [`docs/HANDOFF.md`](docs/HANDOFF.md), [`docs/CODEX_MULTI_PROFILE.md`](docs/CODEX_MULTI_PROFILE.md) |
| CLI, MCP & 에이전트 워크플로 | [`docs/CLI.md`](docs/CLI.md), [`docs/MCP.md`](docs/MCP.md), [`docs/AGENT_WORKFLOWS.md`](docs/AGENT_WORKFLOWS.md), [`AGENTS.md`](AGENTS.md) |
| 아키텍처, 운영 & 브랜치 | [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md), [`docs/OPERATIONS.md`](docs/OPERATIONS.md), [`docs/BRANCHES.md`](docs/BRANCHES.md), [`docs/SHARED_MEMORY.md`](docs/SHARED_MEMORY.md) |
| 검증 근거 & 측정 원장 | [`docs/EVIDENCE.md`](docs/EVIDENCE.md), [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md) |
| 메모리 시스템 비교 & 참고 문헌 | [`COMPARE.md`](COMPARE.md) (Mem0, Letta, Graphiti/Zep, OMEGA, beads, LongMemEval, SkillOpt) |
| 릴리스 & 스크립트 목록 | [`docs/RELEASE.md`](docs/RELEASE.md), [`scripts/README.md`](scripts/README.md) |

## 저장소 및 커뮤니티

```text
crates/           aidememo-core, aidememo-cli, aidememo-python, aidememo-napi
packages/         aidememo-agent-sdk (Python SDK + aidememo-worker-lane)
plugins/          rex, claude, hermes 통합 플러그인
aidememo-skill/   에이전트 스킬 및 설치 가이드 (한국어 / 영문)
docs/ & website/  Docusaurus 문서 원본 및 정적 사이트
scripts/          설치, 릴리스, 검증, CI 헬퍼 스크립트
```

[MIT](LICENSE-MIT) 또는 [Apache-2.0](LICENSE-APACHE) 듀얼 라이선스입니다.
[CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md),
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), [SUPPORT.md](SUPPORT.md)를 참고하세요.
