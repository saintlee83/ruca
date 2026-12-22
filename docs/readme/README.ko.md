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
  Ruca는 <a href="https://github.com/stablyai/orca">Orca</a> IDE를 Rust로 옮겨 독립적으로 개발하는 비공식 프로젝트입니다.<br />코드와 채팅을 나란히 보면서 변경 사항을 검토하고 CLI에서 같은 터미널에 다시 연결하세요.
</p>

<h3 align="center"><a href="#시작하기"><ins>Ruca 실행하기</ins></a> &nbsp;·&nbsp; <a href="../usage.md"><ins>사용 가이드 →</ins></a></h3>

<p align="center">
  <a href="../assets/readme/hero.png"><img src="../assets/readme/hero.png" alt="왼쪽에 워크트리 목록이 있고 Rust 편집기 옆에서 Claude가 수정한 파일과 테스트 결과를 보여 주는 Ruca 데스크톱" width="960" /></a>
</p>

## 주요 기능

<table>
<tr>
<td width="50%" valign="middle">

### 작업별 Git 워크트리

작업마다 브랜치와 폴더를 따로 만드세요. 수정한 내용을 그대로 둔 채 다른 작업으로 전환할 수 있습니다.

[워크스페이스 사용법 →](../usage.md#workspaces)

</td>
<td width="50%" valign="middle">
  <a href="../assets/readme/worktrees.png"><img src="../assets/readme/worktrees.png" alt="main에서 워크트리를 만들고 Codex에 보낼 첫 요청을 작성하는 화면" width="100%" /></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### 채팅과 터미널

채팅에서 답변을 펼쳐 수정한 파일과 실행한 명령을 확인하세요. 터미널에서 에이전트 CLI를 직접 써도 됩니다.

[채팅 설정](../usage.md#agent-chat) · [터미널 →](../../crates/ruca-terminal/README.md)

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

**Tasks**에서 이슈의 **Start**를 누르세요. 첫 요청에 채워진 이슈 내용을 검토한 뒤 새 워크트리에서 에이전트를 실행하세요.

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

변경 전후를 한 열이나 두 열로 비교하세요. 바뀐 줄을 우클릭하면 터미널의 에이전트에게 메모를 보낼 수 있습니다.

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

그래프에서 브랜치가 갈라진 지점을 찾아보세요. 커밋을 열어 변경 내용을 확인하고 직접 커밋하거나 푸시할 수 있습니다.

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

휴대폰에서 호스트에 연결해 프로젝트와 워크트리를 보세요. 호스트가 활동 정보를 공유하면 터미널 상태도 확인할 수 있습니다.

[호스트 설정](../../crates/ruca-host/README.md) · [모바일](../../crates/ruca-mobile/README.md) · [웹 →](../../crates/ruca-web/README.md)

</td>
<td width="50%" valign="middle">
  <a href="../assets/readme/mobile.png"><img src="../assets/readme/mobile.png" alt="연결된 호스트의 프로젝트와 워크트리를 보여 주는 모바일 앱" width="100%" /></a>
</td>
</tr>
</table>

## 지원 에이전트

다음 CLI를 설치하면 **채팅**과 **터미널**에서 모두 사용할 수 있습니다.

<p>
  <kbd>Claude Code</kbd> &nbsp;
  <kbd>Codex</kbd> &nbsp;
  <kbd>Gemini CLI</kbd> &nbsp;
  <kbd>OpenCode</kbd>
</p>

`cargo run --locked -- agent installed`를 실행하면 Ruca가 `PATH`에서 찾은 [터미널 에이전트](../../crates/ruca-terminal/README.md)를 확인할 수 있습니다.

<p>
  <kbd><img src="../../crates/ruca-desktop/assets/agents/copilot.png" alt="" width="16" valign="middle" /> GitHub Copilot</kbd> &nbsp;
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
3. 처음 방문한 빈 작업공간에는 셸이 하나 열립니다. 각 탭 표시줄의 <kbd>+</kbd> 버튼으로 해당 그룹에 터미널이나 채팅을 여세요. 변경 내용은 **Changes**에서 확인할 수 있습니다.

[Tasks](../usage.md#tasks-and-automations)에서 여러 프로젝트의 GitHub 이슈와 PR을 모아 보고, 연결된 작업공간으로 돌아가거나 새 작업공간의 브랜치와 첫 요청을 검토할 수 있습니다. 여러 저장소를 함께 다룰 때는 [폴더 작업공간에 워크트리를 연결](../usage.md#folder-workspaces)하고 저장소별로 변경 내용과 검사 결과를 확인하세요.

설정에서 **Back to app**을 누르면 원래 화면과 입력 위치로 돌아갑니다. 탭 그룹이나 터미널 사이의 구분선을 끌어 크기를 조절하면 작업공간을 다시 열 때도 분할 비율이 유지됩니다. [설정과 탭 단축키](../orca-ui-plan.md#settings-and-tab-workflows)

macOS에서는 **Settings → Terminal → Terminal application**에서 [터미널 앱](../usage.md#terminal-application-on-macos)을 선택하세요. iTerm2, Ghostty, WezTerm 등으로 새 셸을 열 수 있습니다. 분할 창과 에이전트는 Ruca 안에서 실행됩니다. 앱 업데이트 후에는 새 터미널을 열어 [글꼴 합자와 색상](../usage.md#terminal-fonts-and-colors)을 확인하세요.

**Settings → General → Desktop recovery**에서 [설정과 탭 배치의 복구 사본](../usage.md#desktop-recovery)을 저장할 수 있습니다. [미전송 채팅 초안](../usage.md#agent-chat)은 **Settings → Chat**에서 따로 켜야 저장됩니다.

### CLI로 시작하기

데스크톱 앱과 CLI는 같은 프로젝트 목록을 사용합니다. 저장소 루트에서 아래 명령을 실행하세요. 브랜치 이름과 대상 경로는 아직 사용하지 않은 것으로 지정하세요.

```sh
cargo run --locked -- repo add --path .
cargo run --locked -- worktree create --repo . --name feature/demo --path ../ruca-demo
cargo run --locked -- worktree list --json
```

[CLI 명령어](../../crates/ruca-cli/README.md) · [프로필과 마이그레이션](../usage.md#profiles-and-migration) · [헤드리스 빌드](../../BUILD.md#build-targets)

## 개발

Ruca는 자체 Cargo 워크스페이스에서 빌드됩니다. 소스와 프로토콜의 기준 버전은 [Orca 1.4.214 (`5340578`)](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015)입니다.

2026년 12월 21일 기준으로 [데스크톱 UI 구현 계획](../orca-ui-plan.md)의 **463개 항목 중 323개(69.8%)를 완료**했습니다. 80개는 일부 구현했고 60개는 아직 시작하지 않았습니다. 작업 규모와 관계없이 항목별로 집계한 수치입니다.

- [빌드 및 테스트 방법](../../BUILD.md#verification)과 [오프라인 가이드 생성 방법](../../BUILD.md#build-targets)을 확인하세요.
- [터미널 탭과 분할 창](../usage.md#panes-and-tabs), [에이전트 기록과 대화 인계](../usage.md#agent-history-and-handoff) 사용법을 확인하세요.
- [최신 데스크톱 기능 사용법](../orca-ui-plan.md#using-the-latest-desktop-features)과 [기능 비교표](../remaining-features.md)에서 구현 범위와 남은 작업을 볼 수 있습니다.
- [백엔드 구현 계획](../backend-plan.md)과 [RPC 1,363개의 배치별 진행표](../rpc-batches.md)에서 범위와 집계 기준을 확인하세요. [실행 및 복구 가이드](../backend-operations.md)에 로컬·원격 CLI 사용 예시가 있습니다.
- [두 호스트 간 워커 질문 전달](../backend-operations.md#relay-worker-questions-between-hosts), [Claude 질문에 답하기](../backend-operations.md#answer-a-claude-question), [MCP 설정 조회와 미리보기](../backend-operations.md#inspect-mcp-configuration)에 필요한 권한과 명령을 확인하세요.
- [테마와 플러그인](../usage.md#themes-and-plugins), [클라우드 서비스](../usage.md#cloud-services-and-packages), [서명된 업데이트](../../crates/ruca-update/README.md)의 사용법도 확인할 수 있습니다.

## 라이선스

Ruca는 [MIT 라이선스](../../LICENSE)로 배포됩니다.
