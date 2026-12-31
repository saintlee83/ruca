<h1 align="center"><img src="../assets/readme/ruca-macos.png" alt="" width="64" valign="middle" /> Ruca</h1>

<p align="center">
  <a href="../../BUILD.md"><img src="../assets/readme/rust.svg" alt="Rust 1.95.0" /></a>
  <a href="../../LICENSE"><img src="../assets/readme/license.svg" alt="MIT 라이선스" /></a>
  <a href="../../BUILD.md#desktop-prerequisites"><img src="../assets/readme/platforms.svg" alt="macOS, Windows, Linux" /></a>
</p>

<p align="center">
  <sub><a href="../../README.md">English</a> · <strong>한국어</strong></sub>
</p>

<h2 align="center">여러 Git 워크트리에서 코딩 에이전트를 동시에 실행하세요.</h2>

<p align="center">
  Ruca는 <a href="https://github.com/stablyai/orca">Orca</a> IDE를 Rust로 옮겨 독립적으로 개발하는 비공식 프로젝트입니다.<br />에이전트 채팅 옆에서 코드를 검토하고, 데스크톱이나 CLI에서 같은 터미널에 다시 연결하세요.
</p>

<h3 align="center"><a href="#시작하기"><ins>Ruca 실행하기</ins></a> &nbsp;·&nbsp; <a href="../usage.md"><ins>사용 가이드 →</ins></a></h3>

<p align="center">
  <a href="../assets/readme/hero.png"><img src="../assets/readme/hero.png" alt="왼쪽에 워크트리 목록이 있고 Rust 편집기 옆에서 Claude가 수정한 파일과 테스트 결과를 보여 주는 Ruca 데스크톱" width="960" /></a>
</p>

## 주요 기능

<table>
<tr>
<td width="50%" valign="middle">

### 병렬 워크트리

작업마다 브랜치와 작업 폴더를 따로 만드세요. 수정한 내용을 스태시하지 않고도 다른 에이전트로 전환할 수 있습니다.

[워크스페이스 사용법 →](../usage.md#workspaces)

</td>
<td width="50%" valign="middle">
  <a href="../assets/readme/worktrees.png"><img src="../assets/readme/worktrees.png" alt="main에서 워크트리를 만들고 Codex에 보낼 첫 요청을 작성하는 화면" width="100%" /></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### 채팅 또는 터미널

채팅 답변을 펼쳐 수정한 파일과 실행한 명령을 확인하세요. 터미널에서 에이전트 CLI를 직접 실행해도 됩니다.

[채팅](../usage.md#agent-chat) · [터미널 →](../../crates/ruca-terminal/README.md)

</td>
<td width="50%" valign="middle">
  <a href="../assets/readme/agents.png"><picture>
    <source media="(prefers-reduced-motion: no-preference)" type="image/webp" srcset="../assets/readme/agents.webp" />
    <img src="../assets/readme/agents.png" alt="Claude를 선택하고 모델과 권한, 실행 방식을 설정하는 화면" width="100%" />
  </picture></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### GitHub 이슈

**Tasks**에서 이슈의 **Start**를 누르세요. 미리 채워진 요청을 검토한 뒤 새 워크트리에서 에이전트를 실행하세요.

[Tasks](../usage.md#tasks-and-automations) · [GitLab, Linear, Jira →](../orca-ui-plan.md#tasks)

</td>
<td width="50%" valign="middle">
  <a href="../assets/readme/issues.png"><picture>
    <source media="(prefers-reduced-motion: no-preference)" type="image/webp" srcset="../assets/readme/issues.webp" />
    <img src="../assets/readme/issues.png" alt="검색 결과 강조 표시를 요청한 GitHub 이슈 48번에서 워크스페이스를 만드는 화면" width="100%" />
  </picture></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### 변경 검토

변경 전후를 한 열이나 두 열로 비교하세요. 줄을 클릭하거나 여러 줄을 드래그해 메모를 남기고 에이전트에게 보낼 수 있습니다.

[변경 검토 방법 →](../usage.md#review-changes)

</td>
<td width="50%" valign="middle">
  <a href="../assets/readme/review.png"><picture>
    <source media="(prefers-reduced-motion: no-preference)" type="image/webp" srcset="../assets/readme/review.webp" />
    <img src="../assets/readme/review.png" alt="Rust 코드 변경을 한 열과 두 열로 비교하는 화면" width="100%" />
  </picture></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### Git 히스토리

커밋 그래프에서 브랜치의 흐름을 따라가 보세요. 커밋을 열어 변경 내용을 살펴본 뒤, 내가 수정한 내용을 스테이징하고 푸시할 수 있습니다.

[Git 명령어 →](../../crates/ruca-cli/README.md#git-index-and-commit)

</td>
<td width="50%" valign="middle">
  <a href="../assets/readme/history.png"><img src="../assets/readme/history.png" alt="main과 작업 브랜치의 커밋을 함께 표시한 Git 그래프" width="100%" /></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### 워크스페이스 봇

반복할 작업에 맞게 폴더와 에이전트를 지정하세요. 코드 리뷰 템플릿을 쓰거나 직접 지침을 작성할 수 있습니다.

[봇과 예약 실행 →](../../crates/ruca-sessions/README.md)

</td>
<td width="50%" valign="middle">
  <a href="../assets/readme/bots.png"><img src="../assets/readme/bots.png" alt="smart-case 워크트리에서 Codex로 코드 리뷰 봇을 설정하는 화면" width="100%" /></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### 모바일 앱

iPhone이나 Android 기기를 연결해 프로젝트와 워크트리를 둘러보세요. 터미널 상태까지 확인하려면 호스트에서 활동 공유를 켜세요.

[호스트](../../crates/ruca-host/README.md) · [iOS와 Android](../../crates/ruca-mobile/README.md) · [웹 →](../../crates/ruca-web/README.md)

</td>
<td width="50%" valign="middle">
  <a href="../assets/readme/mobile.png"><img src="../assets/readme/mobile.png" alt="연결된 호스트의 프로젝트와 워크트리를 보여 주는 모바일 앱" width="100%" /></a>
</td>
</tr>
</table>

## 지원 에이전트

다음 에이전트는 설치하면 **Chat**과 **터미널**에서 모두 사용할 수 있습니다.

<p>
  <kbd>Claude Code</kbd> &nbsp;
  <kbd>Codex</kbd> &nbsp;
  <kbd>Gemini CLI</kbd> &nbsp;
  <kbd>OpenCode</kbd> &nbsp;
  <kbd>GitHub Copilot</kbd>
</p>

다음 에이전트는 **터미널**에서 사용할 수 있습니다. `cargo run --locked -- agent installed`를 실행하면 Ruca가 `PATH`에서 찾은 [터미널 에이전트](../../crates/ruca-terminal/README.md)를 확인할 수 있습니다.

<p>
  <kbd><img src="../../crates/ruca-desktop/assets/agents/cursor.png" alt="" width="16" valign="middle" /> Cursor</kbd> &nbsp;
  <kbd><img src="../../crates/ruca-desktop/assets/agents/amp.png" alt="" width="16" valign="middle" /> Amp</kbd> &nbsp;
  <kbd><img src="../../crates/ruca-desktop/assets/agents/cline.png" alt="" width="16" valign="middle" /> Cline</kbd> &nbsp;
  <kbd><img src="../../crates/ruca-desktop/assets/agents/goose.png" alt="" width="16" valign="middle" /> Goose</kbd> &nbsp;
  <kbd><img src="../../crates/ruca-desktop/assets/agents/kiro.png" alt="" width="16" valign="middle" /> Kiro</kbd> &nbsp;
  <kbd><img src="../../crates/ruca-desktop/assets/agents/kimi.png" alt="" width="16" valign="middle" /> Kimi</kbd> &nbsp;
  <kbd><img src="../../crates/ruca-desktop/assets/agents/mistral-vibe.png" alt="" width="16" valign="middle" /> Mistral Vibe</kbd> &nbsp;
  <kbd><img src="../../crates/ruca-desktop/assets/agents/qwen-code.png" alt="" width="16" valign="middle" /> Qwen Code</kbd>
</p>

## 시작하기

Git, Rustup과 [운영체제별 필수 도구](../../BUILD.md#desktop-prerequisites)를 설치한 뒤 Ruca 저장소 루트에서 아래 명령을 실행하세요. Rustup을 사용하면 Rust 1.95.0이 자동으로 선택됩니다.

```sh
cargo app
```

1. **Add project**에서 폴더를 열거나 Git 저장소를 복제하세요. 저장소를 새로 만들 수도 있습니다.
2. 별도 워크트리에서 작업하려면 **New workspace**를 선택하세요. 기준 브랜치를 정하고 필요한 경우 에이전트도 고르세요.
3. 비어 있는 새 워크스페이스는 셸 하나로 시작합니다. <kbd>+</kbd>를 누르면 해당 탭 그룹에 터미널이나 채팅이 열립니다. 변경 내용은 **Changes**에서 검토하세요.

같은 드라이브에서 프로젝트 폴더를 옮겼다면 프로젝트 메뉴의 [Locate moved project…](../usage.md#reconnect-a-moved-project)로 채팅과 초안을 다시 연결하세요. 편집기에서 <kbd>F12</kbd>를 눌러 [정의 위치로 이동](../usage.md#navigation)하고 <kbd>Shift</kbd> + <kbd>F12</kbd>로 돌아올 수 있습니다. Ruca에서 만든 새 브랜치는 [첫 푸시 안내](../usage.md#first-push-from-a-new-workspace)를 참고하세요.

[Add project → Remote runtime…](../usage.md#check-a-paired-host-from-the-desktop)에서 공유 계정과 봇의 메모리 정리 상태, 플러그인 패널을 확인하거나 호스트 소유자에게 브라우저 탭을 열어 달라고 요청할 수 있습니다.

[Tasks](../usage.md#tasks-and-automations)에서 여러 프로젝트의 GitHub 이슈와 PR을 선택하세요. 기존 워크스페이스를 열거나, 새 워크스페이스의 시작 브랜치와 요청을 검토할 수 있습니다. 여러 저장소에서 함께 작업하려면 [폴더 워크스페이스에 각 저장소의 체크아웃을 연결](../usage.md#folder-workspaces)하세요.

Settings에서 **Back to app**을 누르면 보던 화면과 입력하던 위치로 돌아갑니다. 구분선을 끌어 두 탭 그룹이나 터미널 창의 크기를 조절하세요. 워크스페이스를 다시 열면 그 비율이 복원됩니다. [설정과 탭 단축키](../orca-ui-plan.md#settings-and-tab-workflows)

macOS에서는 **Settings → Terminal**에서 [터미널 앱](../usage.md#terminal-application-on-macos)을 선택하세요. 새 셸을 iTerm2, Ghostty, WezTerm에서 열 수 있습니다. 분할 창과 Ruca가 관리하는 에이전트는 Ruca 안에 그대로 있습니다. 업데이트한 뒤에는 터미널을 새로 열어야 [글꼴과 색상 설정](../usage.md#terminal-fonts-and-colors)이 적용됩니다.

설정과 탭을 이 컴퓨터에 백업하려면 **Settings → General**에서 [Desktop recovery](../usage.md#desktop-recovery)를 여세요. [보내지 않은 채팅 초안](../usage.md#unsent-messages)과 [저장하지 않은 파일의 편집 내용](../usage.md#unsaved-text)은 기본적으로 이 기기에 보관합니다. **Settings → Chat**에서 각각 끌 수 있습니다.

### CLI 사용해 보기

데스크톱 앱과 CLI는 같은 프로젝트 목록을 사용합니다. 아직 쓰지 않은 브랜치 이름과 경로를 정해 저장소 루트에서 아래 명령을 실행하세요.

```sh
cargo run --locked -- repo add --path .
cargo run --locked -- worktree create --repo . --name feature/demo --path ../ruca-demo
cargo run --locked -- worktree list --json
```

[CLI 명령어](../../crates/ruca-cli/README.md) · [프로필과 마이그레이션](../usage.md#profiles-and-migration) · [헤드리스 빌드](../../BUILD.md#build-targets)

## 개발

Ruca는 자체 Cargo 워크스페이스에서 빌드됩니다. 소스와 프로토콜의 기준 버전은 [Orca 1.4.214 (`5340578`)](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015)입니다.

2026년 12월 30일에 [데스크톱 UI 계획](../orca-ui-plan.md)의 37단계를 모두 구현했습니다(**562/562**). 이 수치는 계획에 명시된 환경에서 구현한 화면과 동작을 집계한 것입니다. 원격 기능과 서비스별 지원 범위는 [기능 점검표](../remaining-features.md)와 [RPC 목록](../rpc-batches.md)에서 별도로 확인할 수 있습니다.

- [Ruca를 빌드하고 테스트](../../BUILD.md#verification)하거나 [오프라인 가이드를 빌드](../../BUILD.md#build-targets)하세요.
- [터미널 탭과 분할 창](../usage.md#panes-and-tabs), [에이전트 기록과 인계](../usage.md#agent-history-and-handoff) 사용법을 알아보세요.
- [최신 데스크톱 기능](../orca-ui-plan.md#using-the-latest-desktop-features)을 써 보거나 [기능 점검표](../remaining-features.md)에서 남은 차이를 확인하세요.
- [백엔드 계획](../backend-plan.md)과 [배치별 RPC 이름 1,363개](../rpc-batches.md)를 살펴보세요. 로컬 CLI와 연결된 CLI로 [작업을 실행하고 복구](../backend-operations.md)할 수도 있습니다.
- [호스트 간 워커 질문 전달](../backend-operations.md#relay-worker-questions-between-hosts), [Claude 질문에 답하기](../backend-operations.md#answer-a-claude-question), [MCP 설정 조회](../backend-operations.md#inspect-mcp-configuration)에는 각각 별도의 호스트 권한이 필요합니다.
- [테마와 플러그인](../usage.md#themes-and-plugins), [클라우드 서비스](../usage.md#cloud-services-and-packages), [서명된 업데이트](../../crates/ruca-update/README.md)도 살펴보세요.

## 라이선스

Ruca는 [MIT 라이선스](../../LICENSE)로 배포됩니다.
