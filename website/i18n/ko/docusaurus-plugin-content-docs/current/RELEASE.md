---
title: 릴리스 체크리스트
description: AideMemo 패키지의 배포 순서와 프리플라이트 검사를 설명합니다.
---

# 릴리스 체크리스트

이 페이지는 패키지 배포 순서를 기록합니다. 의도적으로 보수적입니다. 저수준
패키지를 먼저 배포하고 그 위 계층을 설치해 smoke test합니다.

## 1. 레지스트리와 저장소 설정

첫 실제 배포 전에 repository environment와 registry trusted-publisher 항목을
만듭니다. 설정된 PyPI와 npm 워크플로는 OIDC를 사용하므로 일반 릴리스 경로에
장기 `PYPI_API_TOKEN` 또는 `NPM_TOKEN` 저장소 secret을 추가하지 않습니다.

GitHub environment:

| Environment | 워크플로 | 목적 |
|---|---|---|
| `crates-publish` | `.github/workflows/crates-publish.yml` | crates.io trusted publishing 승인 게이트 |
| `pypi-publish` | `.github/workflows/aidememo-python-publish.yml`, `.github/workflows/aidememo-agent-sdk-publish.yml`, `.github/workflows/hermes-aidememo-publish.yml` | PyPI trusted publishing 승인 게이트 |
| `npm-publish` | `.github/workflows/aidememo-napi-publish.yml` | npm trusted publishing 승인 게이트 |
| `github-pages` | `.github/workflows/pages.yml` | 검증된 Docusaurus 빌드의 OIDC 기반 배포 |

정식 `v<version>` GitHub Release를 게시하면
`.github/workflows/cli-release-assets.yml`도 실행됩니다. 이 워크플로는 macOS와
Linux의 x64/arm64 네이티브 CLI 압축 파일을 빌드하고 `SHA256SUMS`를 만든 뒤
5개 파일을 기존 GitHub Release에 첨부합니다. 행렬 빌드 job은 read-only를
유지하며 publish job에만 `contents: write` 권한이 부여됩니다.

레지스트리 environment에는 reviewer를 요구하고 배포 branch/tag를 프로젝트가
사용하는 릴리스 branch 또는 tag로 제한하는 것을 권장합니다.

첫 문서 배포 전에 **Settings → Pages**에서 publishing source를 **GitHub
Actions**로 설정하고, 생성된 `github-pages` environment를 `main`으로
제한합니다. Pages 워크플로는 빌드 중 repository contents를 read-only로
유지하고 배포 job에만 `pages: write`와 `id-token: write`를 허용합니다. 지원되는
GitHub Pages 콘텐츠는 repository visibility와 별개로 공개 인터넷에서 접근할 수
있으므로 사이트가 공개 준비를 마치기 전에는 활성화하지 않습니다.

PyPI trusted publisher:

| 프로젝트 | GitHub owner/repo | 워크플로 | Environment | 상태 |
|---|---|---|---|---|
| `aidememo-python` | `taeyun16/aidememo` | `aidememo-python-publish.yml` | `pypi-publish` | 워크플로 준비 완료 |
| `aidememo-agent-sdk` | `taeyun16/aidememo` | `aidememo-agent-sdk-publish.yml` | `pypi-publish` | 워크플로 준비 완료 |
| `hermes-aidememo` | `taeyun16/aidememo` | `hermes-aidememo-publish.yml` | `pypi-publish` | 워크플로 준비 완료 |

세 프로젝트 모두 공개 v0.1.0 패키지가 있습니다. 상태 열은 패키지 공개 여부와
분리해 trusted publisher 워크플로 구성을 기록합니다.

npm trusted publisher:

`aidememo-napi` 패키지를 GitHub owner/repo `taeyun16/aidememo`, workflow
`aidememo-napi-publish.yml`, environment `npm-publish`로 등록합니다.

1. `aidememo-napi`

패키지의 첫 OIDC 배포 전에(또는 pending trusted-publisher 설정이 만료된
경우) npmjs.com에서 다음을 수행합니다.

1. 소유자/유지관리자로 로그인한 뒤
   `https://www.npmjs.com/package/aidememo-napi/access`(또는 패키지
   **Settings → Trusted Publisher**)를 엽니다.
2. **Trusted Publisher**에서 **GitHub Actions**를 선택합니다.
3. **Organization or user** = `taeyun16`, **Repository** = `aidememo`,
   **Workflow filename** = `aidememo-napi-publish.yml`(파일명만),
   **Environment name** = `npm-publish`로 설정합니다.
4. 해당 trusted publisher에 직접 `npm publish`를 허용합니다(의도적으로
   staged publish만 쓸 경우는 제외). 저장합니다.
5. 그 워크플로에서 **2일 이내**에 OIDC 배포를 성공시킵니다. 새로 만든
   trusted-publisher 설정은 이 기간 안에 성공 배포로 검증되지 않으면
   만료됩니다. 만료되면 항목을 삭제하고 다시 만든 뒤 재시도합니다.
6. OIDC가 동작한 뒤에는 선택적으로 **Publishing access**를 **Require
   two-factor authentication and disallow tokens**로 바꿔 Trusted Publishing
   (및 대화형 2FA)만 배포할 수 있게 합니다.

`.github/workflows/aidememo-napi-publish.yml`은 read-only GitHub-hosted
native runner에서 5개 플랫폼 바이너리(`darwin-arm64`, `darwin-x64`,
`linux-arm64-gnu`, `linux-x64-gnu`, `win32-x64-msvc`)를 빌드한 뒤 단일
`aidememo-napi` OIDC publish job에서 한 번에 묶어 배포합니다. 인증에는
OIDC만 사용합니다(`id-token: write`, npm CLI ≥ 11.5.1, Node 24,
`package-manager-cache: false`). `NPM_TOKEN`을 추가하거나 token bootstrap
경로를 다시 도입하지 않습니다. 공개 repository 릴리스에는 trusted publishing
기반 npm provenance도 생성됩니다. `npm publish`의 권한처럼 보이는
`404 Not Found`는 보통 trusted-publisher 필드가 run identity와 맞지 않거나,
설정이 만료되었거나, npm이 빈 classic credential로 fallback한 경우입니다.

Rust 크레이트는 `.github/workflows/crates-publish.yml`과 `crates-publish`
environment, crates.io OIDC trusted publisher를 통해 배포합니다. 각
크레이트의 trusted publisher는 workflow 파일명 `crates-publish.yml`과
environment `crates-publish`로 등록합니다(허용 trigger는 `push`, `release`,
`workflow_dispatch`뿐). 최초 릴리스만 운영자 머신에서 bootstrap했으며 일반
릴리스에서는 repository `CARGO_REGISTRY_TOKEN` secret을 사용하지 않습니다.

`OPENAI_API_KEY` 같은 선택형 런타임 key는 로컬 기능
(`aidememo extract --llm`)에 사용하며 릴리스 secret이 아닙니다.

## 2. 로컬 프리플라이트

깨끗한 체크아웃에서 로컬 릴리스 게이트를 실행합니다.

```bash
scripts/release-preflight.sh
```

같은 게이트는 수동 GitHub workflow
`.github/workflows/release-preflight.yml`에서도 사용할 수 있습니다. 일반
release candidate 검사에는 `profile=local`을 사용합니다. Rust 패키지
dry-run 또는 Python/npm 배포 dry-run도 필요할 때만 `profile=full`을
사용하고 workflow input으로 명시적으로 활성화합니다.

이 게이트에는 버전 pin, changelog 릴리스 게이트, registry readiness, public
portability, workflow syntax lint, docs feature coverage, docs-site build,
binding smoke, agent SDK/Hermes wheel smoke, workflow smoke, SDK promotion
check가 포함됩니다.

Changelog 릴리스 게이트는 오프라인이며 현재 릴리스 노트를 `Unreleased`에서
분리한 뒤 통과해야 합니다.

```bash
mise run changelog-release-check
python3 scripts/changelog-release-check.py 0.1.0
```

`CHANGELOG.md`에 빈 `[Unreleased]` section이 하나 있고, 바로 아래에 날짜가
있는 현재 버전 section과 비어 있지 않은 release note가 있는지 확인합니다.
집중된 비릴리스 디버깅에서만 `AIDEMEMO_RELEASE_PREFLIGHT_CHANGELOG=0`을
설정합니다.

Registry readiness 게이트도 오프라인이며 registry 항목을 만들거나 수정하기
전에 통과해야 합니다.

```bash
python3 scripts/registry-readiness-check.py
```

PyPI trusted-publisher project 이름, workflow 이름, GitHub environment, npm
root/platform 패키지 이름, 이 릴리스 문서가 일치하는지 확인합니다. 또한
first-party publish workflow가 장기 publish token 가정으로 회귀하는 것을
거부합니다.

릴리스 tag를 push하기 전에 public onboarding 게이트도 통과해야 합니다.

```bash
python3 scripts/public-portability-check.py
scripts/fresh-checkout-smoke.sh
```

Portability 게이트는 first-party 추적 파일의 개발자별 home path를 거부합니다.
Fresh-checkout smoke는 `.github/workflows/fresh-checkout-smoke.yml`에서도
사용할 수 있으며 `.git`, `target`, Node build output이 없는 복사본에서 다시
빌드하고 결정적인 빠른 시작을 실행합니다.

`maturin`은 `PATH`에서 우연히 발견된 버전이 아니라 `mise.toml`의 고정된
spec을 사용해 `uvx`로 실행합니다.

Python 바인딩은 PyO3 0.29를 사용합니다. Release smoke script는 CI와 같은
Python 3.13 interpreter를 우선하지만 PyO3가 지원하는 로컬 interpreter도
받습니다. 특정 interpreter를 강제하려면 명시적으로 설정합니다.

```bash
AIDEMEMO_PYO3_PYTHON=python3.13 scripts/release-preflight.sh
```

전체 registry dry-run:

```bash
AIDEMEMO_RELEASE_PREFLIGHT_PROFILE=full scripts/release-preflight.sh 0.1.0
```

Full profile은 Rust publish dry-run readiness 게이트도 실행합니다. 독립 실행:

```bash
scripts/cargo-package-readiness.sh
```

CI의 `cargo-package-readiness` job도 같은 게이트를 실행합니다. 이 PR guard는
`aidememo-core`의 `cargo publish --dry-run`을 강제하고, `aidememo-core`가
crates.io에 존재할 때까지 의존 Rust 크레이트를 문서화된 배포 순서 skip으로
유지합니다.

## 3. 릴리스 컷, 태그, 자산 자동화

모든 lockstep 매니페스트(`Cargo.toml`, 내부 `aidememo-core` 의존성 버전,
`Cargo.lock`, Python, npm, `aidememo-agent-sdk`, `hermes-aidememo`)를 한 번에
올리고 `CHANGELOG.md`의 `Unreleased` 항목을 날짜가 있는 버전 section으로
분리하려면 다음을 실행합니다:

```bash
python3 scripts/cut-release.py minor   # 또는 patch | major | X.Y.Z
# 또는 mise 사용: mise run release-cut minor
```

`.github/workflows/release-cut.yml` 워크플로를 수동 실행(`minor`, `patch`,
`major`, 또는 `custom` + `version`, 선택형 `dry_run=true`)하면 `release/v<version>`
브랜치를 푸시하고 `main` 대상 릴리스 PR을 준비할 수도 있습니다.

릴리스 PR이 원격 CI를 통과해 `main`에 병합되면
`.github/workflows/auto-release.yml`이 `v<version>` 태그 존재 여부를 검사합니다:

1. `v<version>` 태그가 없으면 lockstep 버전과
   `scripts/changelog-release-check.py`를 다시 검증하고,
   `scripts/cut-release.py --extract-notes`로 해당 버전의 릴리스 노트를 추출해
   annotated `v<version>` 태그를 푸시한 뒤 GitHub Release를 생성합니다.
2. 이어서 `.github/workflows/cli-release-assets.yml`을 `workflow_call`로 호출해
   네이티브 CLI 아카이브 4종과 `SHA256SUMS`를 빌드하고 GitHub Release에
   첨부합니다.
3. 이어서 `gh workflow run`으로 5개 OIDC trusted-publisher 워크플로
   (`.github/workflows/crates-publish.yml`,
   `.github/workflows/aidememo-python-publish.yml`,
   `.github/workflows/aidememo-agent-sdk-publish.yml`,
   `.github/workflows/hermes-aidememo-publish.yml`,
   `.github/workflows/aidememo-napi-publish.yml`)를 정확한 버전과 live-publish
   input으로 dispatch합니다. 각 publisher는 이미 레지스트리에 있는 버전을
   건너뜁니다. `aidememo-python`은 `manylinux_2_34` Linux 휠을 빌드합니다.
   `hermes-aidememo`는 `aidememo-agent-sdk`가 PyPI에 보일 때까지 polling하므로
   병렬 dispatch에서도 의존 순서를 유지합니다.
4. 이미 `v<version>` 태그가 존재하는 일반 PR 병합에서는 아무 작업 없이 즉시
   종료합니다.

`workflow_run` / tag `push` / `release` 이벤트 대신 `workflow_dispatch`를 쓰는
이유:

- `GITHUB_TOKEN`으로 만든 tag/GitHub Release는 sibling `push` / `release`
  워크플로를 다시 트리거하지 않으므로, auto-release가 publisher를
  `gh workflow run`으로 명시적으로 dispatch해야 합니다.
- crates.io Trusted Publishing은 `workflow_run` event trigger를 거부합니다.
  reusable `workflow_call` publisher는 caller의 `event_name`을 상속하므로,
  OIDC publish job은 독립 `workflow_dispatch` 워크플로여야 합니다.
- 모든 레지스트리 publisher를 같은 허용 trigger 집합(`push`, `release`,
  `workflow_dispatch`)에 맞춰 Trusted Publishing을 일관되게 유지합니다.

정식 소스 릴리스 tag는 `v<version>`이며 첫 공개 릴리스는 `v0.1.0`을
사용합니다. 수동 bootstrap 또는 폴백 태깅 역시 배포할 정확한 commit에서 원격
CI와 full release preflight가 통과한 뒤에만 생성하는 동일한 계약을 따릅니다:

```bash
git tag -a v0.1.0 -m "AideMemo 0.1.0"
git push origin v0.1.0
```

`aidememo-python-v0.1.0`, `aidememo-napi-v0.1.0` 같은 패키지별 tag는 선택형
artifact 또는 dry-run trigger입니다. 정식 `v0.1.0` 소스 tag를 대체하지
않습니다. 태그가 생긴 뒤에는 각 publisher의 `workflow_dispatch` input(정확한
`version`, live 재시도만 `dry_run=false` / `publish=true`)으로 dry-run과
재실행을 수행합니다.

기존 릴리스의 자산을 다시 만들거나 백필하려면 **CLI release assets**를 해당
정확한 tag(예: `v0.1.0`)로 실행합니다. 모든 행렬 빌드가 통과한 뒤에만 업로드가
진행되며, 재실행 시 `--clobber`로 같은 이름의 자산을 교체합니다.

## 4. Rust 크레이트

의존 순서대로 배포합니다.

1. `aidememo-core`
2. `aidememo-cli`
3. `aidememo-napi`, `aidememo-python`

`aidememo-cli`와 모든 네이티브 바인딩은 `aidememo-core`에 의존하므로
같은 버전의 `aidememo-core`가 crates.io에 배포되기 전에는
`cargo publish --dry-run` 검사가 실패합니다.

Readiness script는 기본적으로 `aidememo-core`에 `cargo publish --dry-run`을
실행하고, 첫 배포 순서 blocker가 사라질 때까지 의존 Rust 크레이트를 의도적인
skip으로 기록합니다. 같은 버전의 `aidememo-core`가 crates.io에 보이면 전체
의존 검사를 실행합니다.

```bash
AIDEMEMO_CARGO_PACKAGE_CHECK_DEPENDENTS=1 scripts/cargo-package-readiness.sh
```

## 5. Python 패키지

Composition 패키지보다 네이티브 바인딩을 먼저 배포합니다.

1. `aidememo-python`
2. `aidememo-agent-sdk`
3. `hermes-aidememo`

`aidememo-python` Linux wheel은 반드시 **manylinux**여야 합니다(이 저장소는
`PyO3/maturin-action`으로 `manylinux_2_34` 사용). 최신 `ubuntu-latest`에서
호스트 빌드하면 PyPI가 거부하는 `linux_x86_64`가 나옵니다. publish와
publish-dry-run 워크플로가 같은 manylinux 빌드를 공유하며, 로컬 dry-run
스크립트는 Linux에서 같은 `manylinux_2_34` Docker 이미지를 사용합니다.

로컬 Python payload 검사:

```bash
mise run python-pack-smoke
mise run python-publish-dry-run
mise run agent-sdk-publish-dry-run
mise run hermes-publish-dry-run
```

공개 v0.1.0 패키지는 PyPI에서 설치합니다.

```bash
python -m pip install aidememo-agent-sdk
python -m pip install "aidememo-agent-sdk[binding]"
python -m pip install hermes-aidememo
```

현재
[`Unreleased`](https://github.com/taeyun16/aidememo/blob/main/CHANGELOG.md#unreleased)에
추가된 기능은 다음 버전이 배포될 때까지 checkout 설치를 계속 안내해야
합니다. 현재 handoff, agent profile, worker lane이 여기에 해당합니다.

```bash
python -m pip install -e packages/aidememo-agent-sdk
python -m pip install -e plugins/hermes
```

## 6. Node 패키지

`aidememo-napi`는 5개 플랫폼의 사전 빌드된 `.node` 바이너리(`darwin-arm64`,
`darwin-x64`, `linux-arm64-gnu`, `linux-x64-gnu`, `win32-x64-msvc`)를 모두
포함한 단일 npm 패키지로 배포됩니다. 수동 workflow에 정확한 버전과
`dry_run=false`를 입력하면 `aidememo-napi` trusted publisher 등록을 통해
인증하며, npm에 이미 보이는 버전은 건너뜁니다.

정확한 버전 input으로 각 trusted-publisher workflow를 사용합니다. 기본
workflow mode는 dry-run입니다.

1. `.github/workflows/aidememo-python-publish.yml`
2. `.github/workflows/aidememo-agent-sdk-publish.yml`
3. `.github/workflows/hermes-aidememo-publish.yml`

## 7. 릴리스 후 검사

레지스트리가 공개되기 전에는 post-release smoke를 plan mode로 실행해 수행할
설치 검사를 확인할 수 있습니다.

```bash
scripts/public-registry-smoke.sh
```

각 registry 배포 후 verify mode를 실행합니다.

```bash
AIDEMEMO_PUBLIC_REGISTRY_SMOKE_MODE=verify scripts/public-registry-smoke.sh
```

같은 검사는 수동 GitHub workflow
`.github/workflows/public-registry-smoke.yml`에서도 사용할 수 있습니다.
레지스트리 공개 전에는 `mode=plan`, 배포 후에는 정확한 릴리스 버전과
`mode=verify`를 사용합니다. Workflow는 registry별 toggle을 제공하므로 일부만
배포된 경우 변경된 registry만 검증할 수 있습니다.

이 검사는 임시 환경에 공개 레지스트리의 `aidememo-cli`,
`aidememo-agent-sdk`, `aidememo-agent-sdk[binding]`, `hermes-aidememo`,
`aidememo-napi`를 설치하고 import 또는 실행합니다. 한 registry만 배포했다면
`AIDEMEMO_PUBLIC_REGISTRY_SMOKE_*` toggle로 범위를 좁힙니다.

그런 다음 실제 공개된 패키지의 README와 문서에서 "릴리스 전에는 checkout"
주의 문구를 제거합니다.
