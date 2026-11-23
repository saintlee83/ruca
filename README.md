# Orca Rust

Orca를 Rust로 다시 구현한 독립 IDE입니다. 네이티브 데스크톱과 CLI는 같은 프로젝트·워크트리·세션을 사용합니다. 휴대폰과 다른 컴퓨터에서는 페어링한 호스트를 조회할 수 있습니다. 애플리케이션 로직은 Rust로 작성했고, 모바일 앱에는 운영체제 WebView·보안 저장소·딥링크를 연결하는 Java와 Swift 코드가 포함됩니다.

기준은 Orca 1.4.214의 커밋 `5340578cddee7aae140a9008ab41160cca1fd015`입니다. 포크는 새 Git 이력과 Cargo 워크스페이스를 사용합니다. 이 작업 폴더의 `orca/`는 원본 참조용 체크아웃이며, 포크를 복제한 뒤에는 그 디렉터리 없이도 빌드하고 테스트할 수 있습니다. [원본 소스](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015) · [MIT 라이선스](LICENSE)

개발 도구, 타깃별 명령, 설치 파일 경로는 빌드 문서에서 확인할 수 있습니다. [Rust 빌드 가이드](BUILD.md)

## 실행

Rust 1.95, Cargo, 시스템 링커로 개발하고 있습니다. Git 워크트리 기능에는 Git 실행 파일이 필요합니다. macOS에서는 Xcode Command Line Tools를 사용합니다.

```sh
cargo run --locked -p orca-desktop
```

데스크톱에서 프로젝트를 추가하고 워크스페이스를 선택하세요. **Files**에서 파일을 열고 편집할 수 있습니다. **Changes**에서 Git 상태와 스테이징 전후의 패치를 확인합니다. **Terminal**에서 셸 또는 설치된 에이전트를 선택하고 **Start**를 누르면 해당 워크스페이스 안에서 실행됩니다.

CLI도 같은 프로젝트 목록을 사용합니다. 다음 예시는 현재 저장소에서 새 브랜치와 체크아웃을 만들고 변경 사항을 조회합니다. `../orca-demo`는 아직 존재하지 않는 디렉터리여야 합니다. `--path`를 생략하면 포크 전용 데이터 디렉터리 안에 체크아웃을 만듭니다.

```sh
cargo run --locked -- repo add --path .
cargo run --locked -- worktree create --repo . --name feature/demo --path ../orca-demo
cargo run --locked -- worktree list --json
cargo run --locked -- changes --worktree ../orca-demo --diff
cargo run --locked -- exec --worktree ../orca-demo -- git branch --show-current
cargo run --locked -- agent installed
```

일반 디렉터리는 `repo add --kind folder --path <경로>`로 등록합니다. `worktree current`는 현재 디렉터리를 포함하는 가장 안쪽 워크스페이스를 찾습니다. `repo remove --repo <경로>`는 등록만 해제하며 파일과 브랜치를 보존합니다. 설치된 에이전트는 `agent launch --agent codex --worktree <경로>`처럼 터미널에서 직접 실행할 수 있습니다. CLI 옵션은 `cargo run -- --help`에서 확인할 수 있습니다.

등록 데이터는 운영체제별 사용자 데이터 디렉터리 아래 `orca-rust/projects.json`에 보관합니다. `ORCA_RUST_HOME`에 절대 경로를 지정하면 별도의 프로필을 사용할 수 있습니다. 기존 Orca에서 실행한 `orca repo list --environment local --json` 출력을 파일에 저장하면 `cargo run -- repo import --file <파일>`로 이 컴퓨터의 프로젝트 경로와 표시 이름을 가져올 수 있습니다. 원격 항목은 건너뛰며 같은 파일을 다시 가져와도 중복 등록되지 않습니다. 로컬 경로 검증에 실패하면 등록 목록 전체를 보존합니다.

## 프로젝트와 편집기

**Files**에서 여러 UTF-8 파일을 탭으로 열고 편집합니다. 다른 폴더나 탭으로 이동해도 버퍼는 유지됩니다. 워크스페이스를 떠나거나 앱을 종료할 때 수정한 파일을 각각 저장하거나 버릴 수 있습니다. 파일당 최대 128 KiB, 디렉터리당 512개 항목을 지원합니다. 저장 시 파일 교체·외부 수정을 감지하고 충돌하면 버퍼를 유지합니다. 최종 확인과 교체 사이에 운영체제 잠금을 무시하는 외부 프로세스가 쓰면 경합이 남습니다.

**Changes**는 로컬 diff와 GitHub.com origin의 열린 PR, PR diff를 보여 줍니다. 공개 저장소는 로그인 없이 조회합니다. 비공개 저장소 조회에는 읽기 권한이 있는 `GH_TOKEN` 또는 `GITHUB_TOKEN`이 필요합니다. **Browser**에서 HTTP(S) 주소를 열면 별도의 네이티브 WebView 창이 열립니다. Linux 빌드에는 WebKitGTK 4.1 개발 패키지가 필요하고 Windows 실행에는 WebView2 런타임이 필요합니다.

```sh
orca pr list --worktree .
orca pr diff 42 --worktree .
orca worktree archive --worktree ../orca-demo
orca worktree list --archived
orca worktree restore --worktree ../orca-demo
orca profile import --file /path/to/orca-data.json
```

워크트리 보관은 파일·브랜치·세션을 유지하며 활성 목록에서 숨깁니다. CLI·데스크톱·원격 호스트에 같은 상태가 반영됩니다. 원본 프로필 가져오기는 로컬 프로젝트와 폴더 이름, 디스크에 남은 연결된 워크트리의 보관 상태를 옮깁니다. 원격 항목과 없어진 경로, 보관된 폴더 수를 결과에 표시합니다. 원본 계정 자격 증명은 가져오기 대상에서 제외됩니다.

**Appearance**에서 원본의 `orca-plugin.json` v2 형식 테마 팩 폴더를 선택하고 테마를 적용할 수 있습니다. 설치된 팩과 선택은 포크의 프로필에 저장됩니다. CLI에서는 `orca plugin install --path <폴더>`, `orca theme list`, `orca theme use --id <팩>/<테마>`를 사용합니다. 현재 적용되는 기여 항목은 data 플러그인의 RGB 앱 테마입니다.

## 터미널, 채팅과 봇

터미널은 작업공간별 백그라운드 PTY로 실행됩니다. 데스크톱을 다시 열거나 다른 CLI에서 같은 세션에 연결할 수 있습니다. 최근 출력과 마지막 화면은 로컬 사용자 전용 SQLite 저장소에 남습니다. **Chat**은 설치된 Codex·Claude CLI에 턴을 제출하고, 답변과 공급자 세션 ID를 저장합니다. 로컬 봇 작업은 직접 시작하거나 일정한 간격으로 예약할 수 있습니다. 예약한 작업은 `orca-session scheduler`가 실행 중일 때 시작됩니다. [세션·채팅·봇 명령과 보존 범위](crates/orca-sessions/README.md)

## 원격 호스트와 모바일

`orca-host`는 상태·프로젝트·워크트리 조회와 모바일 초대 교환을 제공합니다. 직접 연결 시 CLI는 `orca-remote status --pairing-file <링크 파일>`을 사용합니다. **Remote runtime**에서도 링크를 선택할 수 있습니다. OpenSSH 호스트는 해당 호스트에서 발급한 루프백 주소의 링크와 기존 SSH 별칭으로 접속합니다. 저장된 환경은 원래 호스트 키를 검증합니다. [호스트 설정·기기 권한 해제](crates/orca-host/README.md)

```sh
orca environment add work --pairing-file /private/work.link --ssh my-work-host
orca environment inspect work repositories
orca-remote worktrees --ssh my-work-host --pairing-file /private/work.link
```

Android와 iOS 앱은 같은 Rust 페어링·조회 코드를 사용합니다. 초대 링크로 호스트에 직접 연결하거나 지정된 릴레이 셀을 거쳐 연결합니다. 호스트에서 `--share-activity`를 켜면 휴대폰에서도 등록된 작업공간의 터미널 상태와 채팅 공급자를 볼 수 있습니다. Android는 Android Keystore, iOS는 Keychain에 자격 증명을 저장합니다. [모바일 빌드와 사용법](crates/orca-mobile/README.md)

브라우저에서는 **Orca Web**에 런타임 링크를 입력해 호스트 상태, 프로젝트, 워크트리와 공유된 활동을 조회합니다. 자격 증명은 연결한 탭의 메모리에 둡니다. [웹 클라이언트 빌드와 실행](crates/orca-web/README.md)

## 클라우드와 패키지

릴레이 진입 서비스는 TLS 종료와 서명된 요청 전달을 맡습니다. 단일 셀 릴레이 서비스는 호스트 제어 연결과 모바일 데이터 연결을 중계합니다. 푸시 게이트웨이는 기기 등록과 요청 검증, SQLite 전송 큐, APNs·FCM 전달을 처리합니다. [릴레이 인그레스](crates/orca-relay-ingress/README.md) · [릴레이 엣지](crates/orca-relay-edge/README.md) · [푸시 게이트웨이](crates/orca-push-gateway/README.md)

macOS 또는 Debian 계열에서는 `./packaging/package.sh`로 패키지를 만듭니다. 설치 파일과 헤드리스 도구 아카이브는 `target/dist/`에 저장됩니다. Mac 앱의 CLI는 `Orca Rust.app/Contents/MacOS/orca`이고, Debian·RPM 패키지의 CLI 명령은 `orca-rust`입니다. Windows CI는 같은 네이티브 x64 실행 파일을 MSI와 NSIS 설치 프로그램으로 묶습니다. [플랫폼별 패키지와 검증 명령](BUILD.md)

관리자가 배포 피드와 공개 키를 설정하면 데스크톱과 `orca-update`에서 서명된 새 버전을 확인하고 설치 파일을 내려받을 수 있습니다. 키 설정, 서명, 검증 방법은 배포 문서에 있습니다. [배포 서명과 업데이트](crates/orca-update/README.md)

## 호환 범위

기준 버전의 런타임에는 이름을 직접 선언한 RPC 메서드가 1,000개 이상 있습니다. 현재 Rust 호스트가 처리하는 범위는 상태·프로젝트·워크트리 조회와 페어링·릴레이 자격 증명 교환입니다. 활동 조회는 포크에서 추가한 선택 기능입니다. [원본 RPC 정의](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods) · [Rust 호스트](crates/orca-host/README.md)

| 영역 | 구현한 범위 | 남은 원본 기능 |
| --- | --- | --- |
| 작업공간과 편집기 | 로컬 Git·폴더, 보관·복원, 파일 탭, GitHub PR 읽기, 데이터 테마와 웹 미리보기 | 다중 창 레이아웃 호환, 리뷰 작성, 원본 설정과 대화 전부 가져오기 |
| 에이전트 | 설치된 TUI 실행, PTY 재접속, Codex·Claude 채팅, 수동·주기적 로컬 봇 작업 | 원본의 전체 공급자별 채팅 API, 달력·이벤트 기반 예약, 위임 실행과 외부 서비스 봇 |
| 모바일·원격 | 모바일 앱, 직접·릴레이 연결, SSH 포워딩, 티켓 교환·권한 해제, 원격 카탈로그와 선택적 활동 조회 | 원본 모바일 터미널·편집기와 전체 원격 RPC |
| 플러그인·클라우드 | v2 테마, 단일 셀 릴레이, SQLite 푸시 게이트웨이 | 실행형 플러그인 SDK, 다중 셀 운영·이전, 외부 커넥터와 운영 배포 |

## 검증

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --workspace
```

검증은 임시 Git 저장소, 별도 프로필, 실제 PTY·OpenSSH·WebSocket·로컬 TLS 서버와 격리된 공급자 테스트 프로세스를 사용합니다. ingress 통합 테스트에는 OpenSSL CLI가 필요합니다. 실제 에이전트 계정, 푸시 자격 증명이나 운영 클라우드 접속 없이 실행할 수 있습니다. 전송·푸시 테스트에는 기준 커밋의 gzip 검사 데이터, TweetNaCl 암호문, 푸시 호스트 인증 테스트 벡터를 사용했습니다. Geist의 라이선스는 글꼴과 함께 보관합니다. [폰트 라이선스](crates/orca-desktop/assets/Geist-OFL.txt)
