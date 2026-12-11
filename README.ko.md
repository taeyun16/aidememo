<div align="center">
  <p>
    <a href="https://aidememo.taeyun.me"><img src="./website/static/img/aidememo-logo.png" alt="AideMemo logo" width="84" height="84"></a>
    &nbsp;&nbsp;&nbsp;
    <a href="https://www.superlogical.com/rex"><img src="./website/static/img/rex-icon.png" alt="Rex terminal icon" width="84" height="84"></a>
  </p>
  <h1 align="center">AideMemo</h1>
  <p><strong>Rex와 코딩 에이전트를 위한 로컬 우선 메모리 계층(Memory Layer).</strong></p>
  <p>
    하나의 Rust 바이너리. 하나의 SQLite 3.51 WAL 저장소(FTS5 + JSONB + 선택형 HNSW). <a href="https://www.superlogical.com/rex">Rex</a> 터미널 토폴로지와 코딩 에이전트를 위해 타입 있는 팩트, 그래프 탐색, 시간 이력, 감사 가능한 핸드오프 포인터를 제공합니다.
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
    <a href="./docs/MEASUREMENTS.md"><img alt="측정된 에이전트 UX와 검색" src="https://img.shields.io/badge/measured-agent%20UX%20%2B%20retrieval-ca8a04?style=flat-square"></a>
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
프로젝트 지식을 단일 임베디드 **SQLite 3.51 WAL** 데이터베이스(FTS5 BM25, JSONB
분석, 시간 유효 기간, 선택형 HNSW 벡터 포함)에 엔티티·관계와 연결된 타입 있는
팩트로 저장하며, 대화 로그를 복사하지 않고 패인·계정·호스트 간에 추적된 작업을
깔끔하게 이동시킵니다.

## 명확한 3계층 분리 아키텍처

AideMemo는 세 계층의 책임을 엄격하게 분리합니다.

| 계층 | 구성 요소 | 역할 |
|---|---|---|
| **실행 평면 (Execution Plane)** | [**Rex**](https://www.superlogical.com/rex) (`>= 1.0.1`) | 4계층 터미널 토폴로지(`Host -> Session -> Tab -> Pane`), `OSC 7501` 상태 배지, `OSC 7577` 세션 복원, Lua 커맨드 팔레트(`plugins/rex`), 라이브 패인 깨우기(`rex send`). |
| **메모리 + 핸드오프 포인터 평면** | **AideMemo** (`aidememo`) | 저수준 SQLite 3.51 WAL 메모리 저장소(`aidememo-core`), FTS5 + JSONB + 선택형 HNSW 검색, 시간 유효성(`as_of` / `supersede`), CAS(compare-and-swap) 핸드오프 세션 포인터. |
| **코딩 에이전트 (Coding Agents)** | Claude Code, Codex, Antigravity, Hermes, pi, Cursor, OpenClaw, OpenCode | MCP(stdio/HTTP 29개 도구), `aidememo-agent-sdk`(Python), CLI(47개 명령, 103개 하위 명령), 또는 Python/Node 네이티브 바인딩으로 메모리를 읽고 기록합니다. |

> **범위 경계:** 고수준 **플리트 제어(Fleet Control)** — 작업 큐, 워커 감시,
> 재시도/리스 스케줄링, 보드 상태, 멀티 에이전트 정책 — 는 **AideMemo 위**에
> 위치합니다. AideMemo는 의도적으로 호스팅 메모리 SaaS, 완전한 에이전트 런타임,
> 플리트 스케줄러, 또는 별도 운영이 필요한 벡터 데이터베이스가 아닙니다. 기본
> 메모리 루프는 외부 LLM API를 호출하지 않으며, 원격 추출·임베딩·리랭크 서비스는
> 명시적 선택 사항입니다.

## 원클릭 Rex 온보딩 (Zero-Config)

명령 한 줄로 Rex와 호스트에 설치된 모든 코딩 에이전트를 즉시 연결합니다:

```bash
aidememo rex setup --force
rex config reload
```

`aidememo rex setup --force`는 `~/.config/rex/aidememo.lua`와
`aidememo-events.lua`를 설치하고, 별도 지정이 없는 기본 저장소를
`~/.aidememo/store.sqlite`(SQLite 3.51 WAL, `store.lock_retry_ms = 5000`)로
승격하며, `$REX_BLOCK`을 통해 각 Rex 탭을 `rex-tab:<window_id>` 네임스페이스로
격리하고, 감지된 에이전트(`claude`, `codex`, `cursor`, `opencode`,
`antigravity`, `pi` 등)에 번들 스킬·MCP·`SessionStart` 훅을 자동 설정합니다.

### 4계층 토폴로지, 라이브 패인 핸드오프, 여유 호스트 오프로드

```bash
# 1. Rex 4계층 토폴로지(Host -> Session -> Tab -> Pane) 조회 및 연결
aidememo rex sessions
aidememo rex tabs [--session Future]
aidememo rex move-tab "Build Tab" --to Future
aidememo rex link "Future:Build Tab"

# 2. 라이브 Rex 패인으로 세션을 넘기거나 Rex를 통해 워커 실행
aidememo handoff send reviewer --rex-wake \
  --focus "Redis timeout 패치 검토" \
  --done-when "핵심 테스트가 통과하고 리뷰 팩트가 기록됨"
aidememo handoff run --via rex codex-two

# 3. 클러스터 여유 용량을 프로빙해 미커밋 패치와 함께 여유 호스트로 오프로드
aidememo rex hosts --probe
aidememo handoff send reviewer \
  --rex-host auto --rex-session Future --rex-spawn window --with-patch \
  --focus "여유 호스트에서 전체 통합 테스트 실행" \
  --done-when "모든 테스트가 통과하고 결과 팩트가 기록됨"

# 4. Primary / Client 멀티 호스트 SQLite WAL 클러스터 동기화
aidememo rex promote --port 3030 --rex-host primary-box
aidememo rex join --rex-host primary-box --port 3030 --tunnel --token-file ~/.aidememo/primary.token
aidememo rex sync
```

커맨드 팔레트 액션, `OSC 7501` / `OSC 7577` 훅, git worktree 격리, 멀티 호스트
클러스터 구성은 [Rex 통합 가이드](docs/REX.md) 및 독립 설치 안내
([한국어](aidememo-skill/setup-rex.ko.md) / [English](aidememo-skill/setup-rex.md))를
참고하세요.

### 채팅이 아니라 작업을 핸드오프

작업 주체가 바뀌면 AideMemo는 대화 기록이 아니라 활성 세션의 제한된 포인터를
명확한 `focus`와 `done_when`과 함께 지정된 코딩 에이전트 계정이나 Rex 패인으로
전달하고, 반환 근거를 같은 세션에 연결합니다:

```bash
eval "$(aidememo session new 'Redis timeout 패치 검토')"
export AIDEMEMO_ACTOR_ID=codex-one
aidememo agent add codex-two --type codex --home /path/to/codex-two-home --workspace "$PWD"
aidememo handoff send codex-two --focus "패치 검토" --done-when "테스트가 통과하고 결과가 기록됨"
aidememo handoff run codex-two
aidememo handoff show handoff-...
```

대화 기록, vendor chat ID, 숨겨진 모델 상태를 복사하지 않습니다. 수신
lifecycle과 운영 경계는 [추적 작업 핸드오프](docs/HANDOFF.md)를 참고하세요.

```mermaid
flowchart TB
    subgraph access["Rex 실행 평면과 에이전트 진입점"]
        rex["Rex Terminal<br/>Host -> Session -> Tab -> Pane"]
        agent["Claude Code / Codex / Antigravity / Hermes / pi / Cursor / OpenClaw / OpenCode"]
        human["CLI 사용자"]
        sdk["aidememo-agent-sdk"]
        mcp["MCP (29개 도구)<br/>stdio / HTTP"]
        cli["CLI<br/>query / search / rex / handoff"]
        bindings["Python / Node"]
        rex --> cli
        agent --> sdk
        agent --> mcp
        human --> cli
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
        external_embed["외부 임베딩 provider<br/>TEI 호환 / OpenAI 호환"]
        external_rerank["외부 재랭커<br/>TEI 호환"]
    end

    sdk --> core
    mcp --> core
    cli --> core
    bindings --> core
    external_embed -. "선택형 embedding provider" .-> semantic
    external_rerank -. "선택형 rerank" .-> ranked
    privacy_model -. "저장 전 정책" .-> write_path
```

실선은 기본 제공 경로입니다. 점선은 로컬 선택형 모델 통합이며 Rust 바이너리에
번들되지 않고 외부 LLM API도 요구하지 않습니다.

## 로컬 SLM 확장(선택형)

AideMemo는 작은 로컬 모델을 메모리 엔진 자체가 아니라 결정적 메모리 코어
주변의 제한된 전문가로 사용합니다. 기본값은 명시적인 타입 쓰기와 BM25 우선
auto-hybrid 검색이며, 아래 모델은 각각 별도로 다운로드하고 설정해야 합니다.

| 역할 | 로컬 모델 | 배치 및 안전 경계 |
|---|---|---|
| 1단계 semantic fallback | `mlx-community/LFM2.5-Embedding-350M-4bit` | `model.provider=lfm-sidecar`로 설정합니다. 약한 BM25 또는 CJK probe만 기존 HNSW 경로로 승격하며 전역 embedding 대체가 아닙니다. 반복 호출에는 warm daemon을 사용합니다. |
| 후보 재랭킹 | `mlx-community/LFM2.5-ColBERT-350M-4bit` | recall이 높은 후보 집합을 호환 로컬 사이드카로 재정렬합니다. 후보 recall과 latency를 먼저 측정해야 하므로 기본값은 꺼짐입니다. |
| 팩트 타입 보조 | `LiquidAI/LFM2.5-1.2B-Instruct-MLX-4bit` + LoRA | 리뷰된 shadow log에서 confidence 기준 `fact_type_hint`를 만듭니다. 명시적 타입을 덮어쓰지 않으며 자동 쓰기가 아닙니다. |
| 쓰기 시점 privacy | OpenAI Privacy Filter MLX `mxfp4` | 저장 전에 민감 구간을 보고·교정·차단합니다. 검색과 latency 및 실패 정책이 달라 별도 선택형 정책으로 둡니다. |

임베딩 모드 선택과 설정은 [임베딩 모드 선택](docs/OPERATIONS.md#pick-embedding-mode),
측정된 배치 경계는 [LFM 모델 배치 전략](docs/MEASUREMENTS.md#lfm-model-placement-strategy)을
참고하세요.

## 왜 AideMemo인가

| 필요 | AideMemo가 제공하는 것 |
|---|---|
| Rex 터미널 토폴로지 메모리 | `aidememo rex setup --force`가 `Host -> Session -> Tab -> Pane` (`$REX_BLOCK`)을 격리된 `rex-tab:<window_id>` 네임스페이스에 바인딩하고 대칭 탭 링크와 멀티 호스트 동기화를 제공합니다. |
| 에이전트·패인 간 핸드오프 | `aidememo_handoff` / `aidememo handoff send`가 vendor 채팅 로그를 복사하지 않고 CAS 세션 포인터(`--rex-wake`, `--via rex`, `--rex-host auto --with-patch`)를 전달합니다. |
| 로컬 에이전트 메모리 | 하나의 바이너리와 하나의 임베디드 SQLite 3.51 WAL 저장소(FTS5 + JSONB + 선택형 HNSW). Postgres, Qdrant, Neo4j, 호스팅 벤더가 필요 없습니다. |
| 에이전트 친화적 SDK 메모리 | `aidememo-agent-sdk`는 코드를 실행하는 에이전트에 `Memory.open`, `search_rows`, `coverage_by`, `aggregate_many`, `remember`를 제공합니다. |
| 제로 토큰 기본 경로 | 기본 캡처, 타입 있는 쓰기, BM25 우선 검색, MCP/SDK 읽기는 외부 LLM API 호출 없이 로컬에서 실행됩니다. |
| 선택형 로컬 SLM 및 프라이버시 | MLX LFM 사이드카로 약한 쿼리 검색, 후보 재랭킹, shadow `fact_type_hint` 분류를 보조하고 OpenAI Privacy Filter로 저장 전 민감 구간을 차단합니다. |
| 벡터 재현 이상의 기능 | 타입 있는 팩트, 엔티티, 관계, 그래프 탐색, 시간 유효성(`as_of` / `supersede`), JSONB 분석(`aidememo analytics`). |
| 여러 Codex / Claude 프로필 | 하나의 저장소를 격리된 `CODEX_HOME` 또는 `CLAUDE_CONFIG_DIR` 프로필에 고정하고, `actor_id` provenance와 재개한 workflow session lineage를 유지합니다. |
| 도구 빌더용 임베딩 | Python(`aidememo-python`)과 Node(`aidememo-napi`) 바인딩이 `aidememo-core`를 인프로세스로 호출합니다. |

## 설치

대표 사용 사례: [Rex 터미널 통합](docs/REX.md) 및
[격리된 Codex 프로필이 하나의 프로젝트 메모리 공유](docs/CODEX_MULTI_PROFILE.md).

### 기본 설치 (SQLite가 기본 로컬 백엔드, 외부 의존성 없음)

SQLite가 기본 로컬 백엔드이며, 기본 바이너리는 번들 `libsqlite3`(SQLite 3.51 WAL +
FTS5 + JSONB)를 포함하므로 C++ 컴파일러 없이 실행됩니다.

```bash
# 사전 빌드 CLI와 MCP 서버 설치(macOS/Linux, arm64/x64)
curl -fsSL https://raw.githubusercontent.com/taeyun16/aidememo/main/scripts/install.sh | bash

# 또는 crates.io에서 빌드하여 설치
cargo install aidememo-cli

# 또는 최신 main 브랜치 설치
cargo install --git https://github.com/taeyun16/aidememo aidememo-cli

# 또는 로컬 체크아웃에서 설치
cargo install --path crates/aidememo-cli
```

바이너리 이름은 `aidememo`입니다. 필요한 경우 `~/.cargo/bin`을 `PATH`에 추가하세요.

### 선택형 Cargo 기능

필요에 따라 추가 기능과 함께 빌드합니다:

```bash
# 선택형 S3 백업/복원 (AWS S3, R2, MinIO)
cargo install --path crates/aidememo-cli --features s3

# 선택형 fastembed (ONNX 기반 BGE 모델)
cargo install --path crates/aidememo-cli --features fastembed
```

워크스페이스 MSRV는 `1.95`입니다. CI와 로컬 개발 버전은 [`mise.toml`](mise.toml)에
고정되어 있으므로 체크아웃에서 `mise install`을 실행하면 동일한 툴체인 버전을
사용할 수 있습니다.

공개 패키지는 [crates.io](https://crates.io/crates/aidememo-cli)의
`aidememo-cli`, PyPI의
[`aidememo-agent-sdk`](https://pypi.org/project/aidememo-agent-sdk/)와
[`aidememo-python`](https://pypi.org/project/aidememo-python/),
[npm](https://www.npmjs.com/package/aidememo-napi)의 `aidememo-napi`로
제공됩니다. 릴리스 노트는 [v0.1.0 릴리스](https://github.com/taeyun16/aidememo/releases/tag/v0.1.0)를
참조하세요(`SHA256SUMS`로 검증 가능한 독립 실행형 CLI 아카이브 제공).

언어 SDK와 네이티브 바인딩도 공개 레지스트리에서 바로 설치할 수 있습니다:

```bash
python -m pip install aidememo-agent-sdk
python -m pip install "aidememo-agent-sdk[binding]"  # 선택형 네이티브 Python 빠른 경로 (aidememo-python)
npm install aidememo-napi                            # 네이티브 Node.js 바인딩
```

> **릴리스 경계:** 공개 v0.1.0 CLI, `aidememo-agent-sdk`, `hermes-aidememo`
> 패키지는 기본 메모리 표면을 제공하며, Rex 토폴로지 명령, CAS 핸드오프
> 포인터, worker lane 추가사항은 [`Unreleased`](CHANGELOG.md)에 있습니다.
> 다음 릴리스 전까지는 현재 `main` 체크아웃에서
> `cargo install --path crates/aidememo-cli`로 설치해 사용하세요.

## 문서 사이트

정적 제품·문서 사이트는 [`website/`](website/)에 있으며 Docusaurus가
[`docs/`](docs/)를 `https://aidememo.taeyun.me/`(한국어는 `/ko/`)에
렌더링합니다. 브라우저 내 로컬 검색 인덱스가 포함되어 별도의 검색 서버나 API
키가 필요 없습니다.

```bash
mise run docs-install
mise run docs-start
mise run docs-build
npm --prefix website run serve

# 한국어 로컬 미리보기, 번역 드리프트 검사, 메시지 갱신
mise run docs-start-ko
mise run docs-i18n-check
npm --prefix website run write-translations:ko
```

`.github/workflows/pages.yml`이 `main` 브랜치에서 프로덕션 빌드를 검증하고
GitHub Pages에 업로드합니다.

## 60초 빠른 시작

체크아웃에서 제로 토큰 명령 하나로 핵심 워크플로를 확인할 수 있습니다:

```bash
scripts/demo-workflow.sh
```

임시 SQLite 저장소를 만들고 Redis decision / lesson / error를 시드한 뒤
간단한 티켓을 시작합니다. 예상 결과는 `OK: sparse ticket recovered decision +
lesson + error context`입니다.

이어서 동일한 기본 기능을 직접 실행해 보세요:

```bash
aidememo init ./my-wiki
aidememo fact add "Decided to use Redis Cluster for cache HA" \
  --type decision \
  --entities Redis,Cache

aidememo query "Redis cache"
aidememo recent -n 10
aidememo graph --from Redis --depth 2 --format mermaid
```

Rex를 사용 중이라면 `aidememo rex setup --force && rex config reload` 한 번으로
Rex와 감지된 모든 코딩 에이전트를 일괄 설정할 수 있습니다. 개별 에이전트에
직접 등록하려면:

```bash
aidememo init --agent codex ./my-wiki
aidememo mcp-install --target codex --source-id my-project --actor-id codex-one

# Claude Code
aidememo mcp-install --target claude --source-id my-project
```

### 코딩 에이전트 설치

| 에이전트 / 터미널 | 권장 설치 |
|---|---|
| Rex Terminal | `aidememo rex setup --force` + `rex config reload` (`plugins/rex`) |
| Claude Code | `plugins/claude` 플러그인 또는 `mcp-install --target claude` + `skill install --target claude` |
| Codex | `mcp-install --target codex`. 격리된 `--codex-home` 프로필 반복 지원 |
| Antigravity | `aidememo rex setup --force`로 자동 감지 또는 공용 `~/.agents/skills/aidememo` |
| Hermes Agent | `skill install --target hermes` + `mcp-install --target hermes`, 또는 `plugins/hermes` (`hermes-aidememo`) |
| pi coding agent | `skill install --target pi`. pi에는 의도적으로 MCP 단계가 없음 |
| Cursor / OpenClaw / OpenCode | `mcp-install --target <agent>`, 지원되는 경우 스킬 함께 설치 |

정확한 명령, 프로필 변수, 검증, 문제 해결은 [`docs/CODING_AGENTS.md`](docs/CODING_AGENTS.md)를
참고하세요. 영문과 한글 독립 가이드도 제공됩니다:

- [Rex Terminal 한국어](aidememo-skill/setup-rex.ko.md) / [English](aidememo-skill/setup-rex.md)
- [Claude Code 한국어](aidememo-skill/setup-claude-code.ko.md) / [English](aidememo-skill/setup-claude-code.md)
- [Codex 한국어](aidememo-skill/setup-codex.ko.md) / [English](aidememo-skill/setup-codex.md)
- [Hermes Agent 한국어](aidememo-skill/setup-hermes.ko.md) / [English](aidememo-skill/setup-hermes.md)
- [pi coding agent 한국어](aidememo-skill/setup-pi.ko.md) / [English](aidememo-skill/setup-pi.md)

## 에이전트 진입점

대부분의 에이전트 턴은 한 번의 메모리 읽기로 시작하고, 질문 형태가 요구할
때만 다른 경로로 분기해야 합니다:

| 작업 형태 | 사용 도구 | 이유 |
|---|---|---|
| 새 이슈, 티켓, PR, 자동화 트리거 | `aidememo_workflow_start` / `aidememo workflow start` | 추적 세션을 만들고 트리거를 저장하며 decision, lesson, error, 최근 팩트, 검색 결과를 반환합니다. |
| 일반 대화형 턴 시작 | `aidememo_context` | 한 번의 MCP 왕복으로 고정 팩트, 개인화, 최근 활동, 주제 맥락을 가져옵니다. |
| 후속 주제 탐색 | `aidememo_query` | 고정/최근 맥락을 이미 불러온 뒤 사용하는 가벼운 주제 검색입니다. |
| 정확한 합계, 횟수, 날짜 집합, 타임라인 | `aidememo_aggregate` | 여러 팩트에 걸친 계산을 결정적으로 수행합니다. 단순 회상이 아니라 교차 팩트 계산을 위한 안전장치로 사용합니다. |
| 지속할 가치가 있는 팩트를 학습 | `aidememo_fact_add` / `aidememo_fact_add_many` | 타입 있는 메모리를 명시적으로 저장합니다. `fact_type`을 생략하면 강한 단서를 결정적으로 추론하고, `session_id`는 후속 팩트를 워크플로 스레드에 유지합니다. |
| 긴 워크플로 재개 | `aidememo_session_canvas` / `aidememo session canvas` / SDK `session_canvas()` | 전체 스레드를 주입하는 대신 팩트 ID 드릴다운이 있는 제한된 Markdown + Mermaid 세션 지도를 가져옵니다. |
| 패인·계정·호스트 간 작업 라우팅 | `aidememo_handoff` + `aidememo_handoff_inbox` / CLI `handoff` / SDK handoff 메서드 | Rex 패인/호스트, Codex → Claude Code, Hermes Kanban → 외부 Codex, `codex-one` → `codex-two` 사이로 CAS 세션 포인터를 dispatch합니다. |
| 프로젝트 맥락 준비 | `aidememo_profile_export` / `aidememo profile export` / SDK `project_profile()` | 현재 타입 팩트에서 읽기 전용 `project_profile.md` 텍스트 뷰를 만듭니다. SQLite 저장소가 계속 원본입니다. |

에이전트가 보는 메모리 프로필 자체도 감사 가능한 산출물로 취급합니다.
[`docs/SKILLOPT_LITE.md`](docs/SKILLOPT_LITE.md)는 SkillOpt에서 영감을 받은
루프를 설명하며, `scripts/skillopt-lite-check.sh`는 후보 `SKILL.md`와 메모리
프로필 편집을 수락하기 전에 검사합니다.

## 추적 워크플로 핸드오프

> 이 절은 아직 릴리스되지 않은 `main` 브랜치를 설명합니다. 자동 수신 경로에는
> `cargo install --path crates/aidememo-cli`와
> `python -m pip install -e ./packages/aidememo-agent-sdk`가 필요하며
> `aidememo-worker-lane --help`로 설치를 확인할 수 있습니다.

연속성의 단위는 정적 프로필이나 복사한 채팅이 아니라 추적 워크플로입니다.
공유 메모리는 항상 사용할 수 있고, 지정한 작업자나 Rex 패인이 소유권을 이어받아
근거를 반환해야 할 때 핸드오프를 명시적으로 사용합니다:

```bash
aidememo agent add codex-two --type codex \
  --home /path/to/codex-two-home --workspace "$PWD" \
  --source-id release-team

AIDEMEMO_ACTOR_ID=codex-one aidememo handoff send codex-two \
  --focus "패키지 메타데이터를 검증한 뒤 릴리스 프리플라이트 실행" \
  --done-when "설치된 wheel과 workspace 메타데이터가 일치하고 preflight 통과"

# 두 번째 Codex 터미널 또는 Rex 패인 오케스트레이션으로 실행:
aidememo handoff run --via rex codex-two

# 반환된 결과 팩트 및 운영 보드 확인:
aidememo handoff show handoff-...
aidememo handoff board --stale-after 1h --include-completed
```

[5단계 핸드오프 가이드](docs/HANDOFF.md)에서 가장 짧은 경로부터 시작하세요.

<details>
<summary>프로토콜, CAS claim 토큰, Rex 오프로드, Hermes Kanban 조합</summary>

`send`는 현재 세션을 `AIDEMEMO_SESSION_ID`(또는 활성 Rex 탭 바인딩)에서,
발신자를 `AIDEMEMO_ACTOR_ID`에서, 수신 런타임·workspace·기본 source 범위를
`codex-two` 설정에서 가져옵니다. 명시적인 route 제어가 필요한 경우 저수준
명령을 사용할 수 있습니다:

```bash
aidememo session handoff "$AIDEMEMO_SESSION_ID" \
  --from-actor codex-one \
  --to-actor codex-two \
  --from codex/coding \
  --to codex/reviewer \
  --source-id release-team \
  --focus "패키지 메타데이터를 검증한 뒤 릴리스 프리플라이트 실행" \
  --done-when "설치된 wheel과 workspace 메타데이터가 일치하고 preflight 통과" \
  --dispatch

AIDEMEMO_ACTOR_ID=codex-two aidememo handoff inbox --source-id release-team
AIDEMEMO_ACTOR_ID=codex-two aidememo handoff accept handoff-...
aidememo handoff outbox --actor-id codex-one
aidememo handoff show handoff-...
```

식별자의 역할은 분리됩니다. `session_id`는 작업 연속성, `source_id`는
프로젝트/테넌트 검색 범위(`rex-tab:<window_id>` 등), `actor_id`는 비밀이 아닌
설치 별칭, agent/profile은 런타임 역할입니다. `--dispatch`가 없으면 읽기 전용
미리보기이며, dispatch 시 수신자는 작은 포인터 레코드만 pull해 `accept` 시점에
현재 세션에서 컨텍스트 패킷을 생성하므로 대화 본문을 복제하지 않습니다.

**이는 의도적으로 Kafka, 작업 큐, 또는 플리트 제어(Fleet Control)가 아닙니다.**
토픽, 오프셋, consumer group, 갱신 가능한 lease, 재전송, exactly-once
브로커 보장이 없습니다. 동시 상태 writer는 compare-and-swap(CAS) 리비전으로
경쟁하고 자동 워커는 고유 claim 토큰을 사용합니다. 고수준 스케줄링, 재시도
정책, 플리트 감시는 AideMemo 위 계층(예: Hermes Kanban 또는 외부 오케스트레이터)의
몫입니다.

Rex 호스트 간 오프로드(`--rex-host auto --with-patch`) 시 AideMemo는
`aidememo rex hosts --probe`로 CPU 부하, 여유 RAM, 활성 패인을 확인하고
여유 호스트에 격리된 worktree 또는 브랜치 패치를 만든 뒤 CAS 포인터와 패치
번들만 대상 Rex 창/패인에 전달합니다.

자동 실행 어댑터가 없는 런타임(`cursor-review` 등)도 `--type manual`로
CLI/MCP/SDK의 `inbox` / `accept` / `heartbeat` / `return`을 사용할 수 있습니다.

### Hermes Kanban 조합

Hermes Kanban과 AideMemo는 상호 보완적인 소유권을 가집니다. Kanban은 정규
작업 상태 머신(카드, 의존성, 원자적 claim, 재시도, heartbeat, 워커 실행, 완료)을
소유하고, AideMemo는 지속 가능한 시맨틱 메모리와 보드 경계 밖 핸드오프
포인터를 소유합니다.

`scripts/demo-agent-handoff.sh`로 토큰 없는 Codex/coding → Hermes/reviewer
전 구간을 확인할 수 있습니다. Scenario P, Q, R, S는 핵심 근거 `4/4` 보존,
raw 세션 JSON 대비 `82.8%` 패킷 축소, 이웃 source 누출 `0`, 배타적 CAS claim
토큰, shell 없는 `aidememo-worker-lane` 실행을 검증합니다.

</details>

## 일반 워크플로

### 검색과 회상

```bash
aidememo search "cache policy" -l 5
aidememo search "레디스 장애 원인" -l 5       # 벡터가 준비되면 약한 lexical/CJK 검색만 auto-hybrid 승격
aidememo search "cache policy" --bm25-only    # 결정적 lexical 빠른 경로
aidememo search "cache policy" --hybrid       # 모든 쿼리에 semantic 검색 강제
aidememo query "Redis" --bm25-only            # 결정적 컨텍스트 팩
aidememo query "Redis" --mode hybrid          # 더 풍부한 맥락, semantic 검색을 사용할 수 있음
aidememo overview
```

선택형 Mac 로컬 실험에서는 TEI 호환 `lfm-sidecar` provider를 통해 MLX LFM
임베딩 모델을 기본 BM25 우선 auto-hybrid gate 뒤에 연결할 수 있습니다.
자세한 설정과 측정 경계는 [임베딩 모드 선택](docs/OPERATIONS.md#pick-embedding-mode)과
[검증 근거](docs/EVIDENCE.md#model-placement)를 참고하세요.

### 지속 가능한 메모리 쓰기와 JSONB 분석

```bash
aidememo fact add "Use LRU for Redis edge caches" \
  --type convention \
  --entities Redis,Cache

aidememo fact supersede <OLD_ID> <NEW_ID> [--source-id ID]
aidememo edit fact <ID> --append "Confirmed in load test"

# 로컬 SQLite JSONB 팩트 분석(외부 의존성 없음)
aidememo analytics stats
aidememo analytics report
```

### 하나의 저장소에서 에이전트 메모리 격리

```bash
aidememo fact add "Agent A prefers bm25 first" --entities Retrieval --source-id agent-a
aidememo fact add "Agent B is testing rerank" --entities Retrieval --source-id agent-b

aidememo search "retrieval preference" --source-id agent-a
```

SQLite 3.51 WAL이 기본 공유 저장소 경로입니다. Rex 내부에서는
`rex.tab_isolation = true`가 쓰기를 자동으로 `rex-tab:<window_id>`에
바인딩하고 읽기 시 연결된 탭들의 네임스페이스를 `|`로 병합(`aidememo rex link`)합니다.
Rex 외부 MCP 에이전트는 `--source-id`로 서버 환경에 `AIDEMEMO_SOURCE_ID`를
설정할 수 있습니다:

```bash
aidememo mcp-install --target codex --source-id agent-a
```

서로 독립적으로 인증되는 에이전트가 HTTP 서버를 공유한다면 bearer token마다
고정된 `source_id`와 `actor_id`를 바인딩하세요:

```json
{"tokens":[{"token":"replace-me","source_id":"agent-a","actor_id":"codex-a"}]}
```

```bash
aidememo mcp-serve --port 3000 --auth-bindings-file ./token-bindings.json
```

신뢰 경계, TLS reverse proxy 지침, 멀티 프로젝트 저장소 격리는
[MCP 설정](website/i18n/ko/docusaurus-plugin-content-docs/current/MCP.md)과
[공유 메모리 배치 가이드](website/i18n/ko/docusaurus-plugin-content-docs/current/SHARED_MEMORY.md)를
참고하세요.

### 에이전트가 코드를 실행할 수 있을 때 Python으로 메모리 조합

한 번의 모델 가시 호출에는 MCP 도구를 사용하고, 중간 행을 LLM 컨텍스트로
보내지 않고 fanout 검색, 중복 제거, 커버리지 검사, 집계, 배치 쓰기를 수행할
때는 `aidememo-agent-sdk`를 사용하세요.

```bash
python -m pip install aidememo-agent-sdk
python -m pip install "aidememo-agent-sdk[binding]"  # 선택형 네이티브 aidememo-python 빠른 경로
```

```python
from aidememo_agent import Memory

mem = Memory.open(source_id="research-alpha")
rows = mem.search_rows([
    "release preflight decisions",
    {"query": "lock retry lessons", "topic": "Shared store"},
])
coverage = mem.coverage_by(rows, ["fact_type"])

mem.remember([
    {
        "content": "Lesson: source-scoped fanout keeps multi-agent memory checks isolated.",
        "fact_type": "lesson",
        "entities": ["aidememo", "Agents"],
    }
])
```

### 간단한 이슈나 티켓에서 시작

```bash
aidememo workflow start "Fix Redis timeout in worker" \
  --body-file issue.md \
  --source github:org/repo#123 \
  --bm25-only \
  --json
```

장기 작업을 재개하기 전에 읽기 전용 세션 캔버스를 내보냅니다:

```bash
aidememo session canvas "$AIDEMEMO_SESSION_ID" --limit 20 --output session_canvas.md
aidememo profile export --output project_profile.md
```

### 동시성이 중요할 때 웜 저장소 공유

```bash
aidememo daemon start
aidememo daemon status

# 또는 HTTP MCP 서버를 명시적으로 실행
aidememo mcp-serve --port 3000
curl http://127.0.0.1:3000/health
curl http://127.0.0.1:3000/admin/status
```

데몬 모드는 저장소와 선택형 임베딩 모델을 웜 상태로 유지해 명령별 열기 비용을
줄입니다. 데몬 없이 동일 호스트 WAL 공유를 사용할 때는
`aidememo config set store.lock_retry_ms 5000`으로 동시 쓰기 경합을 완화할 수 있습니다.

## 측정된 주장

| 측정 | 결과 |
|---|---:|
| LongMemEval-S 검색, bge + 2단계 리랭크 | R@10 `0.992`, MRR `0.958` |
| LongMemEval-S E2E, bge + 리랭크 + MiniMax reader | `74.0%` |
| gbrain-evals BrainBench, aidememo BM25 | P@5 `17.4%`, R@5 `64.1%` |
| gbrain-evals BrainBench, aidememo BM25 데몬 경유 | 동일 점수, `5.7x` 빠름 |
| HTTP 공유 `mcp-serve`, 클라이언트 2개 x 쓰기 10회 | p50 `18.4ms`, p95 `41.8ms`, 20/20 저장 |
| 제로 토큰 워크플로 데모 | `128ms`에 decision + lesson + error 노출 |
| MCP source/actor/backend 설치 Scenario M | 28/28 invariant, 설치된 source + 설치별 actor가 MCP 쓰기/검색/inbox 기본값을 `76.43ms`에 적용 |
| Hermes Memory-as-Code 시나리오 N | 9/9 invariant, SDK fanout/중복 제거/커버리지/집계에서 beta-source 행 제외 |
| `aidememo-agent-sdk` & `hermes-aidememo` 패키지 smoke | wheel 설치 + 산출물/플러그인 검사 통과 (`3.38s` / `4.43s`) |
| `aidememo-napi` 패키지 분리 및 버전 gate | 루트 JS/types 패키지 + 현재 플랫폼 패키지 설치 smoke 및 버전 pin 검증 |
| 릴리스·이식성·새 체크아웃 gate | CI, release preflight, Ubuntu 새 체크아웃 빌드, `public-portability-check.py` 강제 |

방법론, 명령, 주의점은 [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md)를
참고하세요. AideMemo는 SOTA 벤치마크 주장보다 운영 단순성, Rex 통합, 시간
메모리 의미론을 앞세웁니다.

## 기능 지도

| 영역 | 기능 | 상태 |
|---|---|---|
| Rex 통합 | `aidememo rex setup`, 4계층 토폴로지(`Host -> Session -> Tab -> Pane`), `rex link` / `move-tab`, `OSC 7501` / `OSC 7577`, `--rex-wake`, `--via rex`, `--rex-host auto --with-patch`, Primary/Client 클러스터 동기화 | 배포됨 |
| 검색 | SQLite FTS5 BM25, semantic HNSW, hybrid RRF, 선택형 TEI / `lfm-sidecar`, fastembed 및 리랭크 경로 | 배포됨 |
| 그래프 | 엔티티, 팩트, 관계, 탐색, 최단 경로, Mermaid / DOT 내보내기 | 배포됨 |
| 시간 | `supersede`, `current_only`, `as_of`, archive / cold tier | 배포됨 |
| 분석 | 로컬 SQLite 3.51 JSONB 기반 `aidememo analytics` (`rebuild`, `stats`, `query`, `report`) | 배포됨 |
| 에이전트 도구 | `aidememo_workflow_start`, `aidememo_handoff`, `aidememo_handoff_inbox`, `aidememo_context`, `aidememo_query`, `aidememo_aggregate`, `aidememo_fact_add_many`를 포함한 29개 MCP 도구 | 배포됨 |
| 캡처 | `aidememo_extract`, pending review queue, review-only LFM LoRA `fact_type_hint` shadow 경로, 선택형 Hermes/OpenClaw 캡처 어댑터 | 배포됨 |
| 산출물 | 타입 있는 팩트에 대한 제한적이고 감사 가능한 Markdown 뷰인 `aidememo session canvas`, `aidememo session handoff`, `aidememo profile export` | 배포됨 |
| 운영 | `doctor` / MCP `aidememo_doctor`, `overview`, `bench`, `vector-rebuild`, `consolidate`, `auto-relate` | 배포됨 |
| 공유 | `source_id` (`rex-tab:<window_id>`), 설치별 `actor_id`, CAS 핸드오프 포인터, 멀티 프로젝트 저장소, stdio/HTTP MCP, 데몬 탐색, branch log | 배포됨 |
| 코드 우선 조합 | `Memory.open`, `search_rows`, `coverage_by`, `aggregate_many`, `remember`, handoff 메서드를 제공하는 `aidememo-agent-sdk` | 배포됨 |
| 바인딩 | Python (`aidememo-python`), Node (`aidememo-napi`) | 배포됨 |

## CLI 참고

메모리, Rex 토폴로지, 핸드오프, 분석, 유지보수 전반에 걸친 47개 CLI 명령과
103개 하위 명령:

| 분류 | 명령 |
|---|---|
| Rex 토폴로지 & 클러스터 | `aidememo rex setup/status/sessions/tabs/move-tab/link/unlink/hosts/promote/join/leave/sync/wake/bind/unbind` |
| 설정 & 프로젝트 | `aidememo init`, `aidememo init --agent codex`, `aidememo project create/use/list` |
| 읽기 & 분석 | `aidememo search`, `aidememo query`, `aidememo recent`, `aidememo overview`, `aidememo traverse`, `aidememo path`, `aidememo graph`, `aidememo analytics stats/query/report/rebuild` |
| 쓰기 & 생명주기 | `aidememo fact add/supersede/pin/archive/delete`, `aidememo edit fact`, `aidememo entity describe`, `aidememo consolidate` |
| 핸드오프 & 세션 | `aidememo session new/resume/canvas/handoff`, `aidememo agent add/list/show/remove`, `aidememo handoff send/run/show/board/inbox/accept/return/outbox` |
| 유지보수 & 서버 | `aidememo doctor`, `aidememo lint`, `aidememo bench`, `aidememo backup`, `aidememo branch`, `aidememo pending`, `aidememo workflow`, `aidememo ingest`, `aidememo watch`, `aidememo vector-rebuild`, `aidememo mcp`, `aidememo mcp-serve`, `aidememo daemon`, `aidememo mcp-install`, `aidememo config`, `aidememo auth` |

유용한 설정값:

```bash
aidememo config set store.durability eventual    # 쓰기는 빠르지만 전원 손실 안전성 감소
aidememo config set store.lock_retry_ms 5000     # 동시 SQLite WAL 쓰기 경합 완화
aidememo doctor --json                           # Rex 토폴로지, sharing.mode, 데몬 안내 포함
aidememo config set model.provider fastembed
aidememo config set model.name bge-small-en-v1.5
aidememo backup create ~/backups/aidememo       # hot + cold-tier SQLite 스냅샷 + SHA-256 매니페스트
aidememo backup restore ~/backups/aidememo/backup-01... --force
aidememo branch push --branch agent-a --base ~/backups/aidememo/backup-01... ~/backups/aidememo
aidememo branch merge --branch agent-a ~/backups/aidememo
```

Branch log는 하나의 백업 스냅샷에서 병렬 클라우드 에이전트나 what-if 실행이
분기해 승리한 메모리 브랜치만 병합할 수 있게 합니다. 자세한 내용은
[`docs/BRANCHES.md`](docs/BRANCHES.md)를 참고하세요.

## 아키텍처

**`aidememo-core`는 모든 쓰기의 정규 Single Source of Truth(SSOT)입니다.**
타입 있는 팩트, 엔티티, 관계, 시간 유효 기간, FTS5 전문 검색, JSONB 분석,
CAS 핸드오프 포인터를 담은 임베디드 **SQLite 3.51 WAL** 저장소(`hot.sqlite` +
선택형 cold 아카이브)를 유지합니다. 시맨틱 HNSW 벡터는 정규 SQLite 저장소에서
재구축하는 파생 프로젝션입니다.

### 워크스페이스 Crate, SDK, 플러그인

| 구성 요소 | 경로 | 역할 |
|---|---|---|
| `aidememo-core` | `crates/aidememo-core` | 정규 SSOT: SQLite 3.51 WAL 저장소, FTS5 BM25, JSONB 분석, semantic HNSW, 그래프, lint, CAS 핸드오프 원장 |
| `aidememo-cli` | `crates/aidememo-cli` | `aidememo` 바이너리: CLI(47개 명령), Rex 토폴로지 통합, stdio MCP, HTTP/SSE MCP(29개 도구) |
| `aidememo-python` | `crates/aidememo-python` | PyO3 네이티브 Python 바인딩 |
| `aidememo-napi` | `crates/aidememo-napi` | N-API 네이티브 Node.js 바인딩 |
| `aidememo-agent-sdk` | `packages/aidememo-agent-sdk` | 코드를 실행하는 에이전트를 위한 Python 조합 계층(`Memory.open`, `search_rows`, `coverage_by`, `aggregate_many`, `remember`, handoff, `aidememo-worker-lane`) |
| `plugins/rex` | `plugins/rex` | Rex Lua 모듈(`aidememo.lua`), 커맨드 팔레트 액션, `OSC 7501`/`7577` 통합, 백그라운드 이벤트 리스너(`aidememo-events.lua`) |
| `plugins/claude` | `plugins/claude` | Claude Code 플러그인: MCP 설정, 집중 스킬, 읽기 전용 컨텍스트 훅 |
| `plugins/hermes` | `plugins/hermes` | Hermes Agent 플러그인(`hermes-aidememo`): 슬래시 명령, Kanban 경계 훅, 선택형 캡처 어댑터 |

## 영향과 참고 자료

AideMemo는 특정 시스템 하나를 복제하지 않습니다. 에이전트 skill 최적화,
장기 메모리 벤치마크, 시간 지식 그래프, 로컬 코딩 에이전트 도구의 아이디어를
결합합니다:

| 참고 자료 | AideMemo가 차용하거나 대응하는 점 |
|---|---|
| [SkillOpt](https://arxiv.org/abs/2605.23904) / [프로젝트 페이지](https://microsoft.github.io/SkillOpt/) | 에이전트 메모리 skill/profile을 학습 가능한 산출물로 취급합니다. AideMemo는 `scripts/skillopt-lite-check.sh` / `scripts/skillopt-lite-cycle.sh`를 통해 제한된 편집, 검증 gate, 거절 편집 버퍼, 정적 배포를 차용합니다. |
| [SkillOps](https://arxiv.org/abs/2605.13716) | 주기적인 skill library 유지보수와 인접한 관점입니다. AideMemo는 현재 완전한 skill 생태계 그래프 대신 더 가벼운 단일 프로필 루프를 유지합니다. |
| [SkillMOO](https://arxiv.org/abs/2604.09297) | 다목적 skill 튜닝과 인접한 연구입니다. AideMemo는 현재 정확성과 워크플로 invariant를 먼저 검사하며 비용/런타임 trade-off는 향후 optimizer 입력으로 둡니다. |
| [LongMemEval](https://arxiv.org/abs/2410.10813), [LongMemEval-V2](https://arxiv.org/abs/2605.12493) | 장기 개인/에이전트 메모리를 위한 벤치마크 형태입니다. AideMemo는 SOTA 주장을 앞세우지 않고 검색, 집계, reader 측 주의점을 조정하는 데 결과를 사용합니다. |
| [Graphiti](https://github.com/getzep/graphiti) / [Zep](https://www.getzep.com/) | 시간 지식 그래프 의미론과 유효 기간 비교입니다. AideMemo는 유사한 이력 의미론을 하나의 임베디드 SQLite 3.51 WAL 저장소로 제공합니다. |
| [Mem0](https://github.com/mem0ai/mem0), [Letta](https://github.com/letta-ai/letta) | 클라우드/기본 추출 및 memory-OS 대안입니다. AideMemo는 의도적으로 사용자가 에이전트를 선택하는 명시적 로컬 우선 방식을 유지합니다. |
| [Mastra Observational Memory](https://mastra.ai/research/observational-memory), [OMEGA](https://omegamax.co/docs/benchmark-report) | 높은 점수를 기록한 메모리 시스템 참고 자료입니다. AideMemo는 SDK 사용성과 제로 토큰 기본 ingest를 우선하면서 이를 벤치마크 맥락으로 사용합니다. |
| [beads](https://gastownhall.github.io/beads/) | 에이전트 지향 로컬 작업 그래프와 `bd ready` 워크플로입니다. AideMemo는 에이전트 로컬 도구 사용성을 차용하지만 이슈 의존성 추적이 아니라 팩트와 그래프 맥락의 검색에 집중합니다. |

더 넓은 경쟁 구도와 출처 원장은 [`COMPARE.md`](COMPARE.md), 이 README의
주장을 뒷받침하는 명령과 수치는 [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md)를
참고하세요.

## 비교

| 대안 | 이 대안을 선택할 때 | AideMemo를 선택할 때 |
|---|---|---|
| Mem0 | 관리형 메모리와 자동 클라우드 추출이 필요할 때 | 로컬 우선 명시적 팩트, Rex 통합, 기본 벤더 의존성 제거가 필요할 때 |
| Letta | 완전한 상태 기반 에이전트 런타임이 필요할 때 | 이미 Rex + 코딩 에이전트가 있고 연결 가능한 메모리 계층이 필요할 때 |
| Graphiti / Zep | Neo4j와 커뮤니티 탐지가 있는 서버 중심 시간 그래프가 필요할 때 | 유사한 시간 의미론을 단일 임베디드 SQLite 3.51 WAL 바이너리로 사용하고 싶을 때 |
| beads | merge가 있는 의존성 인식 이슈 트래커가 필요할 때 | 팩트와 그래프 맥락에 대한 hybrid 검색이 필요할 때 |
| OMEGA 스타일 시스템 | 더 무거운 프롬프트/훅 구조로 LongMemEval 최고 점수를 최적화할 때 | 이식성, 배포 단순성, 명시적 메모리 제어를 최적화할 때 |

전체 비교: [`COMPARE.md`](COMPARE.md). SDK 승격 기준:
[`docs/SDK_POSITIONING.md`](docs/SDK_POSITIONING.md). 현재 측정 및 릴리스
gate: [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md).

## 저장소 안내

```text
crates/           Rust 워크스페이스 crate 4개 (aidememo-core, aidememo-cli, aidememo-python, aidememo-napi)
packages/         aidememo-agent-sdk (Python 조합 SDK + aidememo-worker-lane)
plugins/          에이전트 및 터미널 통합 (rex, claude, hermes)
aidememo-skill/   에이전트용 skill과 설정 문서 (Rex, Claude Code, Codex, Hermes, pi)
bench/            시나리오 벤치마크와 멀티 에이전트 검사
scripts/          설치, CI, Hermes, 분석 스크립트
docs/             지속 가능한 측정, Rex, 설계 문서
```

에이전트별 지침은 [`AGENTS.md`](AGENTS.md), 로컬 스크립트 구성은
[`scripts/README.md`](scripts/README.md)를 참고하세요.

## 라이선스

AideMemo는 사용자의 선택에 따라 [MIT License](LICENSE-MIT) 또는
[Apache License 2.0](LICENSE-APACHE)로 제공됩니다.

## 보안

취약점은 비공개로 신고해 주세요. [SECURITY.md](SECURITY.md)를 참고하세요.

## 커뮤니티

- Pull request를 열기 전에 [CONTRIBUTING.md](CONTRIBUTING.md)를 읽어 주세요.
- 사용 방법에 관한 질문은 [GitHub Discussions](https://github.com/taeyun16/aidememo/discussions)에 남겨 주세요.
- 버그와 기능 요청은 구조화된 [이슈 양식](https://github.com/taeyun16/aidememo/issues/new/choose)을 사용해 주세요.
- 모든 참여자는 [행동 강령](CODE_OF_CONDUCT.md)을 따라야 합니다.
- 일반적인 지원 범위는 [SUPPORT.md](SUPPORT.md)에 설명되어 있습니다.
