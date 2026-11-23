# Orca Rust

Orca를 독립적으로 빌드할 수 있는 Rust 기반 IDE로 이식하는 포크입니다. 현재 로컬 프로젝트를 열고, Git 워크트리를 만들고, 파일을 편집하고, 같은 작업 디렉터리에서 셸이나 코딩 에이전트를 실행할 수 있습니다. 전체 제품의 기능 호환은 진행 중입니다.

기준은 Orca 1.4.214의 커밋 `5340578cddee7aae140a9008ab41160cca1fd015`입니다. 포크는 새 Git 이력과 Cargo 워크스페이스를 사용합니다. 이 작업 폴더의 `orca/`는 원본 참조용 체크아웃이며, 포크를 복제한 뒤에는 그 디렉터리 없이도 빌드하고 테스트할 수 있습니다. [원본 소스](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015) · [MIT 라이선스](LICENSE)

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

## 이식 현황

| 영역 | 실행 또는 검증 가능한 범위 | 남은 주요 범위 |
| --- | --- | --- |
| 프로젝트와 Git | 기존 로컬 프로젝트 목록 가져오기, Git·폴더 등록, 동시 등록 보존, 워크트리 생성과 탐색, 상태와 스테이징 전후 diff | 대화·설정 등 기존 프로필 전체 가져오기, 워크스페이스 보관·복구, 호스팅 서비스의 PR 리뷰 |
| 데스크톱 | 네이티브 Rust UI, 파일 탐색, 작은 UTF-8 파일 편집과 명시적 저장, 워크스페이스별 PTY | 다중 탭 레이아웃, 브라우저, 플러그인, 배포용 설치 파일과 자동 업데이트 |
| 에이전트 | 설치된 Claude, Codex, Gemini, OpenCode CLI 탐지와 실행 | 네이티브 채팅, 대화 이력, 재시작 후 세션 복구, 작업 분배와 봇 |
| 모바일·원격 전송 | gzip·Brotli·UTF-8 코덱, v2 암호화 프레임, 직접 연결된 원본 런타임의 상태·저장소·워크트리 조회 | iOS·Android 앱, 장치 키 등록과 티켓 교환, SSH 호스트 관리, 원격 데몬 |
| 클라우드 | TLS·WebSocket relay ingress 실행 파일, 푸시 메시지 검증과 호스트 인증 바이트 인코딩 | relay edge와 제어 서비스, 푸시 전달 게이트웨이, 커넥터와 배포 |

편집기는 최대 128 KiB의 UTF-8 일반 파일을 지원합니다. UI의 파일 목록은 디렉터리당 512개, Git 출력은 조회당 256 KiB까지 표시합니다. 저장 직전에 원본과 디스크의 파일을 비교하고 충돌이 있으면 편집 내용을 유지합니다. 운영체제의 파일 잠금을 무시하는 외부 프로그램이 최종 비교와 교체 사이에 쓰는 경우에는 경합이 남습니다. 앱을 종료하면 내장 PTY 세션도 종료됩니다.

`orca-relay-ingress`는 TLS 인증서와 공유 시크릿이 설정된 기존 Orca Relay Edge에 연결하는 서비스입니다. 로컬 IDE는 클라우드 설정 없이 실행됩니다. [서비스 설정과 검증](crates/orca-relay-ingress/README.md)

### 원격 런타임 조회

원본 Orca 호스트에서 발급한 직접 연결용 런타임 액세스 링크(`orca pair`)를 파일에 저장한 뒤 아래 명령을 실행합니다. 파일 내용은 링크 한 줄 또는 base64 페어링 코드입니다. `--pairing-file`을 생략하면 표준 입력으로 읽습니다. 데스크톱의 **Remote runtime** 창에서도 액세스 링크 파일을 선택한 뒤 조회할 수 있습니다. 조회할 때마다 새 v2 세션을 만들고, 링크의 호스트 공개 키와 서버의 인증 응답을 검증합니다. v2와 CLI 호출자 식별을 지원하는 호스트가 필요합니다. 암호 연산에는 libsodium을 사용합니다.

```sh
cargo run --locked -p orca-remote -- status --pairing-file /path/to/runtime-link
cargo run --locked -p orca-remote -- repositories --pairing-file /path/to/runtime-link
cargo run --locked -p orca-remote -- worktrees --pairing-file /path/to/runtime-link
```

## 검증

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --workspace
```

검증은 임시 Git 저장소, 별도 프로필, 실제 PTY와 로컬 TLS 서버를 사용합니다. ingress 통합 테스트에는 OpenSSL CLI가 필요합니다. 실제 에이전트 계정, 푸시 자격 증명이나 운영 클라우드 접속 없이 실행할 수 있습니다. 전송·푸시 테스트에는 기준 커밋의 gzip 검사 데이터, TweetNaCl 암호문, 푸시 호스트 인증 테스트 벡터를 사용했습니다. Geist의 라이선스는 글꼴과 함께 보관합니다. [폰트 라이선스](crates/orca-desktop/assets/Geist-OFL.txt)
