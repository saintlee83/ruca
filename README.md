# ruca

ruca는 Orca를 Rust로 다시 구현한 독립 IDE입니다. 네이티브 데스크톱과 CLI는 같은 프로젝트·워크트리·세션을 사용합니다. 휴대폰과 다른 컴퓨터에서는 페어링한 호스트를 조회할 수 있습니다. 애플리케이션 로직은 Rust로 작성했고, 모바일 앱에는 운영체제 WebView·보안 저장소·딥링크를 연결하는 Java와 Swift 코드가 포함됩니다.

기준은 Orca 1.4.214의 커밋 `5340578cddee7aae140a9008ab41160cca1fd015`입니다. ruca는 원본 소스와 프로토콜을 참조해 별도의 Git 이력과 Cargo 워크스페이스에서 개발했습니다. 이 작업 폴더의 `orca/`는 원본 참조용 체크아웃이며, 포크를 복제한 뒤에는 그 디렉터리 없이도 빌드하고 테스트할 수 있습니다. [원본 소스](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015) · [MIT 라이선스](LICENSE)

데스크톱과 모바일 런처는 ruca 전용 아이콘을 사용합니다. 같은 벡터 원본에서 Windows ICO, macOS ICNS와 플랫폼별 PNG를 만들었습니다. [ruca 아이콘 원본](packaging/ruca.svg)

앱 없이 개발할 때는 `cargo backend-test`로 검사하고 `cargo backend-release`로 CLI·호스트·세션·클라우드 서비스를 빌드합니다. [Rust 빌드 가이드](BUILD.md) · [Git·리뷰·이슈·플러그인 CLI](crates/orca-cli/README.md)

기존 orcad v1 이전의 RPC 요청 파일은 `ruca migration verify`로 검사하고 `ruca migration apply`로 로컬 카탈로그에 반영합니다. [오프라인 카탈로그 이전](docs/legacy-migration.md)

## 실행

Rust 1.95, Cargo, 시스템 링커로 개발하고 있습니다. Git 워크트리 기능에는 Git 실행 파일이 필요합니다. macOS에서는 Xcode Command Line Tools를 사용합니다.

```sh
cargo run --locked -p orca-desktop
```

데스크톱에서 프로젝트를 추가하고 워크스페이스를 선택하세요. **Files**에서 파일을 열고 편집할 수 있습니다. **Changes**에서 Git 상태와 스테이징 전후의 패치를 확인합니다. **Terminal**에서 셸 또는 설치된 에이전트를 선택하고 **Start**를 누르면 해당 워크스페이스 안에서 실행됩니다.

CLI도 같은 프로젝트 목록을 사용합니다. 다음 예시는 현재 저장소에서 새 브랜치와 체크아웃을 만들고 변경 사항을 조회합니다. `../ruca-demo`는 아직 존재하지 않는 디렉터리여야 합니다. `--path`를 생략하면 포크 전용 데이터 디렉터리 안에 체크아웃을 만듭니다.

```sh
cargo run --locked -- repo add --path .
cargo run --locked -- worktree create --repo . --name feature/demo --path ../ruca-demo
cargo run --locked -- worktree list --json
cargo run --locked -- changes --worktree ../ruca-demo --diff
cargo run --locked -- exec --worktree ../ruca-demo -- git branch --show-current
cargo run --locked -- agent installed
```

일반 디렉터리는 `repo add --kind folder --path <경로>`로 등록합니다. `worktree current`는 현재 디렉터리를 포함하는 가장 안쪽 워크스페이스를 찾습니다. `repo remove --repo <경로>`는 등록만 해제하며 파일과 브랜치를 보존합니다. 설치된 에이전트는 `agent launch --agent codex --worktree <경로>`처럼 터미널에서 직접 실행할 수 있습니다. CLI 옵션은 `cargo run -- --help`에서 확인할 수 있습니다.

등록 데이터는 운영체제별 사용자 데이터 디렉터리 아래 `ruca/projects.json`에 보관합니다. `RUCA_HOME`에 절대 경로를 지정하면 별도의 프로필을 사용할 수 있습니다. 기존 `orca-rust` 프로필만 있으면 그 디렉터리를 계속 사용합니다. 이전 환경 변수 `ORCA_RUST_HOME`도 지원하며 `RUCA_HOME` 설정이 우선합니다. 기존 Orca에서 실행한 `orca repo list --environment local --json` 출력을 파일에 저장하면 `cargo run -- repo import --file <파일>`로 이 컴퓨터의 프로젝트 경로와 표시 이름을 가져올 수 있습니다. 원격 항목은 건너뛰며 같은 파일을 다시 가져와도 중복 등록되지 않습니다. 로컬 경로 검증에 실패하면 등록 목록 전체를 보존합니다.

릴레이, 푸시 게이트웨이, 커넥터 깨우기 서비스와 터미널은 `RUCA_RELAY_*`, `RUCA_PUSH_*`, `RUCA_WAKE_*`, `RUCA_TERMINAL_WINDOWS_SHELL`, `RUCA_OMP_FRESH_CONFIG`를 사용합니다. 기존 `ORCA_` 설정은 대응하는 `RUCA_` 값이 없을 때 읽습니다.

## 프로젝트와 편집기

**Files**에서 여러 UTF-8 파일을 탭으로 열고 편집합니다. 다른 폴더나 탭으로 이동해도 버퍼는 유지됩니다. 워크스페이스를 떠나거나 앱을 종료할 때 수정한 파일을 각각 저장하거나 버릴 수 있습니다. 파일당 최대 128 KiB, 디렉터리당 512개 항목을 지원합니다. 저장 시 파일 교체·외부 수정을 감지하고 충돌하면 버퍼를 유지합니다. 최종 확인과 교체 사이에 운영체제 잠금을 무시하는 외부 프로세스가 쓰면 경합이 남습니다.

**Changes**는 로컬 diff와 GitHub.com origin의 열린 PR, PR diff를 보여 줍니다. 공개 저장소는 로그인 없이 조회합니다. 비공개 저장소 조회에는 읽기 권한이 있는 `GH_TOKEN` 또는 `GITHUB_TOKEN`이 필요합니다. **Browser**에서 HTTP(S) 주소를 열면 별도의 네이티브 WebView 창이 열립니다. Linux 빌드에는 WebKitGTK 4.1 개발 패키지가 필요하고 Windows 실행에는 WebView2 런타임이 필요합니다.

```sh
ruca pr list --worktree .
ruca pr diff 42 --worktree .
ruca worktree archive --worktree ../ruca-demo
ruca worktree list --archived
ruca worktree restore --worktree ../ruca-demo
ruca profile import --file /path/to/orca-data.json
```

워크트리 보관은 파일·브랜치·세션을 유지하며 활성 목록에서 숨깁니다. CLI·데스크톱·원격 호스트에 같은 상태가 반영됩니다. 원본 프로필 가져오기는 로컬 프로젝트와 폴더 이름, 디스크에 남은 연결된 워크트리의 보관 상태를 옮깁니다. 원격 항목과 없어진 경로, 보관된 폴더 수를 결과에 표시합니다. 원본 계정 자격 증명은 가져오기 대상에서 제외됩니다.

**Appearance**에서 원본의 `orca-plugin.json` v2 형식 테마 팩 폴더를 선택하고 테마를 적용할 수 있습니다. 설치된 팩과 선택은 포크의 프로필에 저장됩니다. CLI에서는 `ruca plugin install --path <폴더>`, `ruca theme list`, `ruca theme use --id <팩>/<테마>`를 사용합니다. 실행형 v2 플러그인은 CLI에서 모듈을 설치해 명령·이벤트를 실행하고 전용 저장소를 사용할 수 있습니다. [플러그인 명령과 권한](crates/orca-cli/README.md)

## 터미널, 채팅과 봇

터미널은 작업공간별 백그라운드 PTY로 실행됩니다. 데스크톱을 다시 열거나 다른 CLI에서 같은 세션에 연결할 수 있습니다. 최근 출력과 마지막 화면은 로컬 사용자 전용 SQLite 저장소에 남습니다. **Chat**은 설치된 Codex·Claude CLI에 턴을 제출하고, 답변과 공급자 세션 ID를 저장합니다. 세션 CLI는 Gemini와 OpenCode도 지원합니다. 봇은 수동 실행, 고정 간격, 시간대가 지정된 달력 일정, 이벤트 트리거를 지원합니다. `ruca-session scheduler`가 저장된 작업을 가져와 실행합니다. [세션·채팅·봇 명령과 보존 범위](crates/orca-sessions/README.md)

## 원격 호스트와 모바일

`ruca-host`는 상태·프로젝트·워크트리 조회와 모바일 초대 교환을 제공합니다. 호스트가 명시적으로 공유한 작업공간에서는 원격 CLI로 파일과 터미널 출력을 읽고, 편집 권한을 받은 UTF-8 파일은 읽을 때의 서명과 대조해 저장할 수 있습니다. 생성 권한이 있는 워크트리에서는 기존 항목을 보존하면서 파일과 폴더를 만들 수 있습니다. 직접 연결 시 CLI는 `ruca-remote status --pairing-file <링크 파일>`을 사용합니다. **Remote runtime**에서도 링크를 선택할 수 있습니다. OpenSSH 호스트는 해당 호스트에서 발급한 루프백 주소의 링크와 기존 SSH 별칭으로 접속합니다. 저장된 환경은 원래 호스트 키를 검증합니다. 등록한 Linux 게스트에는 서명된 헤드리스 도구를 설치하거나 업데이트할 수 있습니다. `ssh-prepare`에 `--start --pairing-out ./private/new.link`를 더하면 검증된 호스트를 SSH 세션 동안 실행하고 새 페어링 링크를 받습니다. [호스트 설정·기기 권한 해제](crates/orca-host/README.md)

```sh
ruca environment add work --pairing-file /private/work.link --ssh my-work-host
ruca environment inspect work repositories
ruca-remote --environment work ssh-prepare --feed ./signed-feed.json --public-key ./publisher.pub
ruca-remote worktrees --ssh my-work-host --pairing-file /private/work.link
```

Android와 iOS 앱은 같은 Rust 페어링·조회 코드를 사용하며, 호스트를 최대 32개 저장해 전환·이름 변경·삭제할 수 있습니다. 초대 링크로 호스트에 직접 연결하거나 지정된 릴레이 셀을 거쳐 연결합니다. 호스트에서 `--share-activity`를 켜면 휴대폰에서도 등록된 작업공간의 터미널 상태와 채팅 공급자를 볼 수 있습니다. Android는 Android Keystore, iOS는 Keychain에 자격 증명을 저장합니다. [모바일 빌드와 사용법](crates/orca-mobile/README.md)

브라우저에서는 **ruca Web**에 런타임 링크를 입력해 호스트 상태, 프로젝트, 워크트리와 공유된 활동을 조회합니다. 워크트리의 파일을 탐색하고 편집 권한이 있는 UTF-8 파일을 저장할 수 있습니다. 자격 증명은 연결한 탭의 메모리에 둡니다. [웹 클라이언트 빌드와 실행](crates/orca-web/README.md)

## 클라우드와 패키지

릴레이 진입 서비스는 TLS 종료와 서명된 요청 전달을 맡습니다. 릴레이 디렉터는 호스트별 셀 배정을 저장하고 각 셀은 호스트 제어 연결과 모바일 데이터 연결을 중계합니다. 커넥터 깨우기 서비스는 인증한 구독자의 WebSocket으로 서명 검증을 마친 알림을 전달합니다. 푸시 게이트웨이는 기기 등록과 요청 검증, SQLite 전송 큐, APNs·FCM 전달을 처리합니다. [릴레이 인그레스](crates/orca-relay-ingress/README.md) · [릴레이 엣지](crates/orca-relay-edge/README.md) · [푸시 게이트웨이](crates/orca-push-gateway/README.md) · [커넥터 깨우기](crates/orca-connector-wake/README.md)

macOS 또는 Debian 계열에서는 `./packaging/package.sh`로 패키지를 만듭니다. 설치 파일과 헤드리스 도구 아카이브는 `target/dist/`에 저장됩니다. Mac 앱의 CLI는 `ruca.app/Contents/MacOS/ruca`이고, Debian·RPM 패키지의 CLI 명령은 `ruca`입니다. Windows CI는 같은 네이티브 x64 실행 파일을 MSI와 NSIS 설치 프로그램으로 묶습니다. [플랫폼별 패키지와 검증 명령](BUILD.md)

관리자가 배포 피드와 공개 키를 설정하면 데스크톱과 `ruca-update`에서 서명된 새 버전을 확인하고 설치 파일을 내려받을 수 있습니다. 키 설정, 서명, 검증 방법은 배포 문서에 있습니다. [배포 서명과 업데이트](crates/orca-update/README.md)

## 호환 범위

[미구현·부분 구현 기능과 집계 기준](docs/remaining-features.md)에서 비앱·공용·앱 작업별 현황을 확인할 수 있습니다.

기준 버전의 생성된 매개변수 목록에는 런타임 RPC 이름이 1,159개 있습니다. 워크플로별 집계 문서에는 Rust 호스트가 처리하는 원본 메서드 이름 수와 포크 전용 이름이 함께 기록됩니다. 원본 체크아웃이 있으면 `python3 docs/runtime-coverage.py /path/to/orca`로 Rust 호스트에서 발견한 메서드 이름과 남은 이름을 네임스페이스별 JSON으로 출력합니다. 아래 표는 사용자 작업 기준의 호환 범위입니다. 로컬 CLI에서 제공하는 명령과 페어링한 원격 클라이언트가 호출할 수 있는 RPC의 범위는 다릅니다. [원본 RPC 목록](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts) · [Rust 호스트 권한과 명령](crates/orca-host/README.md)

| 영역 | Rust에서 사용할 수 있는 기능 | 남은 원본 기능 예시 |
| --- | --- | --- |
| Git과 이슈 | 저장소 생성·복제, 그룹·워크트리·sparse 프리셋·연결 이슈 관리, Git 원격 동기화, 스테이징·커밋·브랜치 전환·병합·리베이스·충돌 복구, GitHub 이슈·PR 리뷰·검사 결과·커밋 지정 병합, GitLab 이슈·MR 토론·파이프라인과 작업 결과, Linear·Jira 이슈 관리, 서비스별 기본 계정과 저장소별 계정 지정, GitHub·GitLab 리뷰 스택 계획, Google Workspace CLI | OAuth·키체인 로그인, 병합 대기열·스택 PR, 전체 호스팅 서비스별 작업 |
| 세션과 봇 | PTY 재접속, Codex·Claude·Gemini·OpenCode 대화, 원본 Orca·OpenCode SQLite와 공급자 텍스트 기록 가져오기, OpenCode 2의 분기 지점·부모 세션 보존, 달력 예약, GitHub·Slack·Linear 서명 웹훅과 중복 제거, 채팅 전문 검색·인계본 내보내기, 그룹 토론·작업 보드·봇 기억, 태스크 승인과 명시적인 워커 실행, 지정한 봇으로 작업 인계 | 공급자별 전체 기록 및 도구 호출 재현, 다단계 위임과 봇 간 질의, Gmail 등 다른 서비스의 이벤트 수집 |
| 원격 호스트 | 직접·SSH·WSL 게스트·릴레이 연결, 카탈로그, 초대·권한 해제, 워크트리 파일·폴더 생성, 내용·경로 검색, 바이너리 청크 읽기와 조건부 텍스트 저장, Git 상태·참조·이력·브랜치/커밋 비교·blame, HEAD·스테이징·작업 파일 비교, 버전 지정을 지원하는 아티팩트 게시·철회, 지정된 PTY의 실시간 JSON 출력·입력·화면 크기 조정 | 모바일용 바이너리 다중 터미널 스트림, 최초 SSH 연결 시 호스트 자동 기동, 실제 Windows WSL 서비스 검증과 게스트 수명 주기 |
| 플러그인 | v2 데이터 테마, 패키지 내부 ES 모듈의 명령·이벤트와 설치 스냅샷, 프로젝트 조회와 플러그인별 저장소, 매니페스트 기본값과 CLI·워커의 설정 읽기·변경·복원 | 전체 SDK 권한, Node.js 모듈과 UI 패널 |
| 클라우드 | 인그레스, 호스트별 드레인, 여러 디렉터의 PostgreSQL 배정 공유, SQLite 펜싱·이전, 푸시·깨우기, GCE 단일 셀 배포 구성 | 운영 중인 셀 간 세션·자격 이전, 자동 리전 장애 전환, 운영 클라우드 검증 |
| 앱 | 네이티브 데스크톱, 모바일 호스트 전환, 웹 공유 파일 편집·저장 충돌 처리와 기존 PTY 열기·입력 | 원본 다중 창 레이아웃, 모바일 편집기·터미널, 웹 터미널 생성·탭 동기화 |

## 검증

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --workspace
```

검증은 임시 Git 저장소, 별도 프로필, 실제 PTY·OpenSSH·WebSocket·로컬 TLS 서버와 격리된 공급자 테스트 프로세스를 사용합니다. ingress 통합 테스트에는 OpenSSL CLI가 필요합니다. 실제 에이전트 계정, 푸시 자격 증명이나 운영 클라우드 접속 없이 실행할 수 있습니다. 전송·푸시 테스트에는 기준 커밋의 gzip 검사 데이터, TweetNaCl 암호문, 푸시 호스트 인증 테스트 벡터를 사용했습니다. Geist의 라이선스는 글꼴과 함께 보관합니다. [폰트 라이선스](crates/orca-desktop/assets/Geist-OFL.txt)
