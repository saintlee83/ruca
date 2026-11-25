# ruca 빌드

저장소 루트에서 실행합니다. Rustup은 `rust-toolchain.toml`의 Rust 1.95.0, rustfmt, Clippy를 선택합니다. `Cargo.lock`을 커밋하고 로컬·CI·배포 명령에서 `--locked`로 같은 의존성을 사용합니다. 원본 `orca/` 체크아웃, Electron, Node.js는 빌드에 필요하지 않습니다.

## 빌드 대상

| 목적 | 명령 | 기본 결과 |
| --- | --- | --- |
| 기본 CLI 개발 빌드 | `cargo build --locked` | `target/debug/ruca` |
| 데스크톱 개발 실행 | `cargo app` | 네이티브 IDE 실행 |
| 앱 제외 테스트·린트 | `cargo backend-test`, `cargo backend-lint` | CLI·호스트·서비스 및 공유 라이브러리 테스트, 경고 검사 |
| 앱 제외 릴리스 빌드 | `cargo backend-release` | 헤드리스 도구 4개, 업데이트 CLI 1개, 클라우드 실행 파일 5개 |
| GUI 없는 호스트 빌드 | `cargo headless-release` | `target/release/`의 CLI·호스트·원격 조회·세션 도구 4개 |
| 데스크톱 배포 빌드 | `cargo desktop-release` | `target/release/`의 데스크톱 도구 6개 |
| 클라우드 서비스 빌드 | `cargo cloud-release` | `target/release/`의 클라우드 실행 파일 5개 |
| 브라우저 클라이언트 | Emscripten SDK를 활성화한 뒤 `crates/ruca-web/build.sh` | `target/ruca-web/`에 HTML·JavaScript·WebAssembly, `target/dist/ruca-web-<버전>.zip` |
| 워크스페이스 전체 빌드 | `cargo build --locked --workspace` | 호스트 OS에서 지원하는 바이너리·라이브러리 |
| Rust API 문서 | `cargo doc --locked --workspace --no-deps` | `target/doc/<크레이트>/index.html` |
| 오프라인 사용·빌드 가이드 | `python3 docs/build.py` | `target/guide/index.html`, `target/dist/ruca-guide-<버전>.zip` |
| Android APK | `./packaging/mobile.sh android` | `target/dist/ruca-mobile-<버전>-debug.apk` |
| Android 릴리스 App Bundle | `./packaging/mobile.sh android-bundle` | `target/dist/ruca-mobile-<버전>-unsigned.aab` |
| iOS 기기용 릴리스 | `./packaging/mobile.sh ios-device` | `target/dist/ruca-mobile-<버전>-ios-device-arm64-unsigned.zip` |
| iOS 시뮬레이터 | `./packaging/mobile.sh ios-simulator` | `target/ios-simulator/<아키텍처>/ruca.app`과 `target/dist/`의 ZIP |

Windows 실행 파일에는 `.exe`가 붙습니다. Cargo 패키지에는 `ruca-*` 이름을 사용합니다. Rust 코드에서 패키지를 가져올 때는 `ruca_workspace`처럼 밑줄을 사용합니다. 각 빌드 명령이 선택하는 패키지는 저장소의 Cargo 별칭에 정의돼 있습니다. 특정 기능만 검사할 때는 `cargo test --locked -p ruca-workspace`처럼 패키지를 선택하면 됩니다. [Cargo 별칭](.cargo/config.toml) · [워크스페이스 정의](Cargo.toml)

| Cargo 패키지 | 산출물 또는 역할 |
| --- | --- |
| `ruca-cli`, `ruca-desktop` | `ruca`, `ruca-desktop` |
| `ruca-host`, `ruca-remote` | `ruca-host`, `ruca-remote`와 클라이언트 라이브러리 |
| `ruca-sessions`, `ruca-update` | `ruca-session`, `ruca-update`와 데스크톱이 공유하는 라이브러리 |
| `ruca-relay-ingress`, `ruca-relay-edge`, `ruca-push-gateway`, `ruca-connector-wake` | 인그레스·셀·디렉터·푸시·커넥터 깨우기 서비스와 펜스 브로커 |
| `ruca-workspace`, `ruca-terminal` | 프로젝트 저장소, Git, PTY와 TUI 에이전트 |
| `ruca-transport`, `ruca-relay-client`, `ruca-push-contract` | 코덱, 암호화 프레임, 릴레이 클라이언트, 푸시 계약 |
| `ruca-artifacts`, `ruca-env` | 아티팩트 문서·게시와 공통 런타임 환경 설정 |
| `ruca-mobile` | Android용 네이티브 공유 라이브러리, iOS용 정적 라이브러리 |
| `ruca-web` | 브라우저 탭 안에서 페어링·조회하는 Rust WebAssembly 라이브러리 |

## 데스크톱 도구

- **macOS**는 Xcode Command Line Tools와 Git을 사용합니다. IDE는 시스템 WebKit을 사용합니다. iOS 타깃에는 iPhone SDK가 포함된 전체 Xcode가 추가로 필요합니다.
- **Windows** 네이티브 빌드는 Visual Studio C++ Build Tools, Windows SDK, MSVC Rust 타깃을 사용합니다. 브라우저 창은 Microsoft Edge WebView2 Runtime을 사용합니다.
- **Debian·Ubuntu** 전체 빌드는 C/C++ 링커, pkg-config, Git, WebKitGTK 4.1, GTK·X11·Wayland·OpenGL 개발 라이브러리를 사용합니다. X11 실행에는 `libxkbcommon-x11-0`도 필요합니다.

```sh
sudo apt-get update
sudo apt-get install -y build-essential git pkg-config libwebkit2gtk-4.1-dev \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-0 libgl1-mesa-dev \
  libx11-dev libxi-dev libxcursor-dev libxrandr-dev openssl
```

Rustup의 `rustup target add`는 해당 타깃의 Rust 표준 라이브러리를 설치합니다. 다른 OS로 교차 빌드할 때는 타깃용 C 링커·SDK도 필요합니다. 패키지를 배포할 운영체제에서 네이티브로 빌드하는 경로를 CI에서 제공합니다. [데스크톱 CI](.github/workflows/rust.yml)

백엔드 업그레이드 전 사용 중인 모든 ruca 호스트·세션을 중지하고 프로필을 백업하면 이전 버전으로 복구할 수 있습니다. 현재 채팅 SQLite 스키마는 v7입니다. 기존 프로필을 열면 이전 버전에서 순서대로 마이그레이션합니다. 구버전으로 되돌릴 때는 업그레이드 전 프로필 백업을 복원하세요. SSH 표시 이름과 연결 승인은 해당 카탈로그 필드를 지원하는 바이너리에서 읽습니다.

헤드리스 서버에서는 Rust와 C/C++ 빌드 도구로 `cargo headless-release`를 실행합니다. Rust CLI는 원본 플러그인의 ES 모듈 실행에 QuickJS를, Rust 호스트는 원격 Git 조회에 네트워크 전송 기능을 끈 libgit2를 링크합니다. 아카이브를 푼 뒤 `ruca`로 프로젝트를 등록하고 `ruca-host`로 페어링 링크를 발급합니다. Git 작업에는 서버의 Git 실행 파일을 사용합니다. [호스트 구동 방법](crates/ruca-host/README.md)

## 검사

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

앱을 제외한 빌드와 검증은 다음 명령으로 실행합니다. `backend-release`는 워크스페이스의 19개 크레이트 가운데 16개를 선택해 비앱 실행 파일 10개를 빌드합니다. Git과 OpenSSL CLI를 설치하면 임시 저장소와 로컬 TLS를 사용하는 통합 테스트도 실행할 수 있습니다.

```sh
cargo backend-lint
cargo backend-test
cargo backend-release
CARGO_TARGET_DIR="$PWD/target/backend" python3 packaging/headless.py --backend target/release
CARGO_TARGET_DIR="$PWD/target/backend" python3 docs/build.py
python3 packaging/smoke-backend.py target/backend/dist
./packaging/checksums.sh target/backend/dist
```

패키징할 때 각 바이너리의 실행 파일 형식과 CPU 아키텍처를 검사합니다. 교차 빌드에는 `--target`으로 Cargo에서 사용한 대상 트리플을 지정하세요.

이 작업공간에는 소스 커밋별 검증 빌드가 `target/ruca/checkpoints/`에 있습니다. `afcf770` 빌드는 macOS·Linux의 ARM64와 x64, Windows x64 패키지 다섯 개를 제공합니다. 각 패키지의 실행 파일 10개를 빌드 출력과 대조했고, macOS ARM64에서 서로 다른 테스트 552개, Linux ARM64에서 551개를 통과했습니다. Windows 실행 검사는 Wine에서 수행했습니다. 다운로드 없이 해당 빌드와 증거 파일을 다시 확인하려면 저장소 루트에서 아래 명령을 실행합니다.

`afcf770`의 Linux x64 패키지는 실제 OpenSSH 및 직접 페어링으로 Linear 이슈·워크스페이스와 GitLab 이슈·MR을 조회했습니다. Linear 요청 98건의 문서와 입력값을 공식 스키마에 대조했습니다. 자체 호스팅 GitLab에서 소유자가 MR을 생성할 때 숫자 프로젝트 ID 전용 경로를 끝까지 사용하는 수정은 후속 소스 `06bcd4f`에 있습니다. [패키지와 기능별 검증](target/ruca/checkpoints/afcf770/README.md)

```sh
(cd target/ruca/checkpoints/afcf770 && shasum -a 256 -c SHA256SUMS)
```

후속 비앱 배포본 `d5f06c3`도 같은 다섯 플랫폼에 각각 실행 파일 10개를 제공합니다. 직접 연결과 실제 OpenSSH에서 macOS ARM64·Linux x64 배포본을 실행했고, PostgreSQL 17·tmux·메모리 압력 시험을 포함해 macOS ARM64에서 서로 다른 테스트 571개, Linux ARM64에서 570개가 통과했습니다. Linux 첫 실행의 시간 초과 두 건과 재실행 결과를 함께 보관했습니다. Windows x64는 Wine에서 시험했습니다. 기존 파일 교체는 원본을 보존하며 거부됐고, 신규 저장·업로드는 통과했습니다. [배포본과 검증 결과](target/ruca/checkpoints/d5f06c3/README.md)

비앱 배포본 `25b1080`은 macOS ARM64·x64, Linux ARM64·x64, Windows x64의 실행 파일 10개씩과 같은 커밋의 Git 번들을 제공합니다. macOS ARM64에서 서로 다른 Rust 테스트 613개, Linux ARM64에서 614개가 통과했습니다. 실제 OpenSSH로 서명된 Linux 게스트를 설치·기동하고 새 연결에서 65,555바이트를 검증했습니다. Jira·GitLab 변경과 웹훅 삭제는 격리된 서비스에서 시험했습니다. Windows는 Wine에서, WSL 게스트 설치는 Linux 모사 환경에서 실행했습니다. [패키지 다운로드와 검증 결과](target/ruca/checkpoints/25b1080/README.md)

비앱 배포본 `164167a`에는 5개 플랫폼의 실행 파일 총 50개와 독립 Git 번들이 있습니다. macOS ARM64에서 서로 다른 테스트 642개, Linux ARM64에서 643개가 통과했습니다. 실제 SSH로 Linux에 서명된 패키지를 설치하고 환경 이름으로 재접속해 자격을 갱신했습니다. Windows x64는 Wine에서 검증했습니다. 새 프로필에 동시에 대화를 가져올 때 첫 실행에서 SQLite 잠금이 한 번 발생했고 같은 ZIP 재시도는 통과했습니다. 이후 `40252b6`에서 초기화를 직렬화했고, 수정한 Windows 실행 파일로 새 프로필과 기존 프로필의 동시 요청 30건을 확인했습니다. [배포 파일·소스·검증 기록](target/ruca/checkpoints/164167a/README.md) · [수정 후 동시 실행](target/ruca/checkpoints/827f8b5/verification/windows-overlap.json)

`main`에서 빌드하면 이 배포본 이후 추가된 현재 Linear 이슈에 댓글·답글 달기, 이슈 추정치·마감일 편집, 활성 터미널 조회, GitLab 이슈 생성·포크 MR 병합, Jira 생성 화면의 표준 필드 입력, 승인한 폴더 이동·재귀 삭제를 사용할 수 있습니다. 페어링한 클라이언트에서는 GitHub 이슈 유형과 Linear 태스크 속성을 수정하고, 승인된 GitHub Projects v2 뷰와 Git 브랜치별 체크아웃 경로를 조회할 수 있습니다. SSH 대상 검색·로그인 확인과 최초 설치·등록, 재시작 후 같은 환경 이름으로 재접속하는 기능도 포함합니다. [기능별 지원 범위](docs/remaining-features.md)

위 예시는 비앱 실행 파일 10개를 담은 압축 파일과 가이드를 `target/backend/dist/`에 저장합니다. 패키지 검사 도구는 여러 플랫폼의 아카이브가 함께 있어도 이 컴퓨터에 맞는 파일을 골라 실행합니다. 압축을 푼 바이너리로 플러그인의 설정 저장·복원과 페어링한 워크트리의 노트북 생성·충돌 거부·파일 저장을 검사합니다. 특정 아키텍처나 버전을 검사하려면 아카이브 경로를 직접 전달하세요. [헤드리스 명령](crates/ruca-cli/README.md) · [호스트 권한](crates/ruca-host/README.md) · [비앱 릴리스 CI](.github/workflows/backend.yml)

릴레이 디렉터의 PostgreSQL 테스트 두 개는 별도 데이터베이스가 필요합니다. Docker가 실행 중일 때 `./packaging/test-director-postgres.sh`를 실행하면 루프백 임시 포트의 PostgreSQL 17에서 두 항목을 포함한 릴레이 테스트를 수행합니다. 이 스크립트는 테스트 전용 역할과 데이터베이스 컨테이너를 만들고 완료 후 제거합니다. 릴리스 모드에서는 `./packaging/test-director-postgres.sh --release`를 사용합니다. Ubuntu x64 백엔드 CI도 같은 스크립트를 실행합니다.

Linear 연동은 공식 SDK 스키마로 요청 문서 전체를 검사할 수 있습니다. Python 환경에 `graphql-core==3.2.6`을 설치하고 고정 버전의 `schema.graphql`을 받은 뒤 `python3 packaging/test-linear-schema.py /path/to/schema.graphql`을 실행합니다. 사용한 스키마의 SHA-256은 `e1320809eee99cfb76a0d12811d82b96a02381a30d7cef1845a1f92fddbd2658`입니다. [Linear 공식 스키마](https://github.com/linear/linear/blob/2ca00918e3ae699a0aa1a6b07330b433397cd201/packages/sdk/src/schema.graphql)

Git·PTY·SQLite·WebSocket·TLS 통합 테스트는 임시 프로젝트와 프로필을 만듭니다. 일부 TLS 테스트는 OpenSSL CLI를 실행합니다. Linux 데스크톱과 브라우저를 격리된 X11 화면에서 확인하려면 `xvfb`, `xdotool`, `xauth`, Python 3을 설치한 뒤 다음을 실행합니다.

```sh
cargo desktop-release
./packaging/smoke-linux.sh target/release
```

## 설치 파일

| 대상 | 패키징 방법 | 결과 |
| --- | --- | --- |
| macOS | `./packaging/package.sh` | `target/dist/ruca-<버전>-<아키텍처>.{pkg,dmg,zip}` |
| Debian·Ubuntu | `./packaging/package.sh` | `target/dist/ruca_<버전>_<아키텍처>.deb` |
| Linux RPM·AppImage | 같은 아키텍처의 Linux에서 `./packaging/linux-extra.sh target/dist/*.deb` | DEB와 같은 폴더에 `.rpm`, `.AppImage` |
| Windows x64 | Windows에서 `cargo desktop-release`로 만든 6개 EXE를 Linux로 복사한 뒤 `./packaging/windows.sh <EXE 폴더>`, `./packaging/nsis.sh <EXE 폴더>` 실행 | `target/dist/ruca-<버전>-windows-x64.msi`, `*-windows-x64-setup.exe` |
| 헤드리스 도구 | `cargo headless-release` 후 `python3 packaging/headless.py target/release` | `target/dist/ruca-headless-<버전>-<플랫폼>.tar.gz`, Windows는 ZIP |

`package.sh`는 빌드와 패키지 생성을 함께 실행합니다. macOS에서는 codesign, pkgbuild, ditto, hdiutil을, Linux에서는 dpkg-deb를 사용합니다. 두 스크립트 환경 모두 Python 3이 필요합니다. macOS에서 Intel용 패키지를 만들려면 `rustup target add x86_64-apple-darwin` 후 `CARGO_BUILD_TARGET=x86_64-apple-darwin ./packaging/package.sh`를 실행합니다. Mac 앱과 포함된 도구에는 ad-hoc 서명을 적용합니다.

Windows 설치 파일을 조립하는 Linux 빌더에는 Cargo, `wixl`, `msitools`, `nsis`, Python 3.11 이상이 필요합니다. 두 설치 프로그램은 Cargo에 고정된 Microsoft WebView2 로더 DLL과 라이선스를 포함합니다. 브라우저 창은 PC에 설치된 Edge WebView2 Runtime을 사용합니다. CI는 Windows의 MSVC 빌드를 패키징합니다. Linux에서 Windows용 실행 파일까지 만들려면 MinGW-w64 C/C++ 컴파일러·binutils·make를 설치한 뒤 아래 명령을 사용합니다. 이 경로는 Cargo에 고정된 libsodium 소스를 대상 Windows 런타임에 맞춰 컴파일합니다. Windows 헤드리스 도구 4개는 `./packaging/cross-windows.sh --headless`로, 전체 비앱 실행 파일은 `./packaging/cross-windows.sh --backend`로 빌드할 수 있습니다.

```sh
rustup target add x86_64-pc-windows-gnu
./packaging/cross-windows.sh
./packaging/windows.sh target/x86_64-pc-windows-gnu/release
./packaging/nsis.sh target/x86_64-pc-windows-gnu/release
```

공용 배포를 위한 Apple Developer ID·공증, Windows Authenticode 및 모바일 스토어 서명에는 배포자의 자격 증명이 필요합니다. 업데이트 피드 발행 절차는 별도 문서에 있습니다. [서명된 업데이트](crates/ruca-update/README.md)

릴리스 파일을 모두 모은 뒤 macOS·Linux에서 `./packaging/checksums.sh`를 실행하면 같은 디렉터리에 `SHA256SUMS`가 생성됩니다. 받은 폴더에서 `shasum -a 256 -c SHA256SUMS` 또는 `sha256sum -c SHA256SUMS`로 전송된 파일의 바이트를 확인합니다.

Debian 패키징은 `dpkg-dev`의 `dpkg-shlibdeps`로 실행 파일 6개에 필요한 공유 라이브러리와 최소 버전을 계산합니다. DEB의 실제 요구 사항은 `dpkg-deb -f <패키지.deb> Depends`로 확인합니다. RPM·AppImage 빌더는 `rpm`, `squashfs-tools`, `curl`을 사용합니다. AppImage도 호스트의 GTK 3, WebKitGTK 4.1, 그래픽 라이브러리를 사용합니다. Debian 12의 amd64·arm64 산출물에서 확인한 최소 glibc 버전은 데스크톱이 2.35, 헤드리스 도구가 2.34입니다. 원본 배포 기준은 데스크톱 glibc 2.31과 서버 glibc 2.28입니다. [Linux 패키지 의존성과 실행](packaging/linux-extra.md) · [원본 glibc 검사](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/config/scripts/native-build/linux/verify-linux-glibc-floor.cjs)

## 웹·모바일·클라우드

브라우저 클라이언트는 Emscripten 4.0.22, Rust `wasm32-unknown-emscripten` 타깃을 사용합니다. 빌드 디렉터리를 `python3 -m http.server --bind 127.0.0.1 --directory target/ruca-web 8787`로 열고 런타임 링크를 입력합니다. 호스트 인증과 암호화는 네이티브 클라이언트와 같은 Rust 코드를 사용합니다. [웹 빌드와 실행](crates/ruca-web/README.md)

Android 프로젝트는 Gradle Wrapper, JDK 17 또는 21, Android SDK 35, Build Tools 35.0.0, NDK 27.2.12479018, cargo-ndk 4.1.2로 `arm64-v8a`와 `x86_64`를 빌드합니다. iOS 프로젝트의 Xcode 빌드 단계는 대상 SDK에 맞는 Rust 라이브러리를 링크합니다. macOS에서 iOS SDK 선택 상태는 아래 명령으로 확인할 수 있습니다. 전체 앱 검증은 iOS 시뮬레이터나 기기에서 수행합니다. [모바일 도구와 명령](crates/ruca-mobile/README.md) · [모바일 CI](.github/workflows/mobile.yml)

Gradle을 직접 실행할 때는 `crates/ruca-mobile/android`에서 `./gradlew :app:assembleDebug`로 기기에 설치할 APK를 만들거나 `./gradlew :app:bundleRelease`로 최적화한 Rust 라이브러리가 들어 있는 AAB를 만듭니다. Gradle 출력은 각각 `app/build/outputs/apk/debug/app-debug.apk`와 `app/build/outputs/bundle/release/app-release.aab`입니다. 배포자 서명은 별도 단계입니다. 실제 iPhone에 설치하려면 Xcode에서 `crates/ruca-mobile/ios/ruca.xcodeproj`를 열고 개발팀과 기기를 선택합니다.

```sh
xcode-select -p
xcrun --sdk iphonesimulator --show-sdk-path
xcrun simctl list devices available
```

클라우드 이미지는 인그레스, 릴레이 셀·디렉터, 푸시, 커넥터 깨우기와 펜스 브로커를 담습니다. 서비스마다 같은 이미지에서 해당 명령을 실행합니다. CI는 Linux amd64와 arm64에서 이미지를 빌드하고 격리된 컨테이너로 검사합니다. `docker load -i ruca-cloud-<버전>-linux-<아키텍처>.tar.gz`로 읽으면 `ruca-cloud:<버전>-<아키텍처>` 태그가 복원됩니다. [릴레이 컨테이너와 설정](crates/ruca-relay-edge/README.md) · [푸시 공급자 설정](crates/ruca-push-gateway/README.md) · [클라우드 이미지 CI](.github/workflows/cloud.yml)

```sh
./packaging/build-cloud.sh -t ruca-cloud:local
./packaging/smoke-cloud.sh ruca-cloud:local
```

## 원본 배포 대상과 남은 차이

| 원본 배포 대상 | Rust 포크의 현재 범위 |
| --- | --- |
| 데스크톱 설치 파일과 `orcad` 서버 배포본 | macOS·Linux·Windows 데스크톱 패키지와 헤드리스 호스트 도구. 서명된 Linux SSH·WSL 게스트 도구 설치를 제공하며, 실제 Windows WSL 서비스·원본 서버 템플릿·운영체제별 입력·알림 헬퍼 호환은 남아 있습니다. |
| 브라우저 IDE, 모바일 웹 번들, 문서 사이트 | Rust WebAssembly 클라이언트는 런타임 상태·프로젝트·워크트리·활동을 조회합니다. 포크의 가이드는 rustdoc으로 HTML·ZIP을 생성합니다. 원본 브라우저 편집기·터미널, 별도 모바일 웹 및 원본 문서 전체 이식은 남아 있습니다. |
| 클라우드 작업자·저장소 | 다중 셀 배정 디렉터, 셀, 인그레스, 푸시, 커넥터 깨우기와 자체 호스팅 펜스 브로커를 제공합니다. 관리형 인프라 자동화, 운영 중 세션 이전과 PostgreSQL 배포는 남아 있습니다. |
| 공개 릴리스 채널 | 로컬 설치 파일과 업데이트 피드 서명 도구를 제공합니다. 원본 Homebrew 채널, 모바일 스토어 발행과 운영 클라우드 배포는 별도 운영 작업입니다. |

원본 기준은 Orca 1.4.214입니다. [데스크톱 패키징](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/config/electron-builder.config.cjs) · [웹 빌드](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/vite.web.config.ts) · [원본 클라우드 앱](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps)

## 산출물과 사용자 데이터

`target/`은 Cargo 빌드 결과와 로컬 패키지 디렉터리입니다. `CARGO_TARGET_DIR`를 설정하면 빌드 캐시와 데스크톱 패키지의 `dist/` 경로가 함께 이동합니다. Rust 프로필 데이터 경로는 `RUCA_HOME`으로 별도 지정합니다. Gradle과 Xcode는 각자 빌드 디렉터리를 관리합니다. 네이티브 CI는 일회성 러너에서 `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`으로 캐시 공간을 줄입니다. [CI 러너 사양](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)

서로 다른 커밋을 `git archive`로 풀어 배포본을 만들 때는 커밋별 `CARGO_TARGET_DIR`를 사용하세요. 여러 스냅샷에 같은 캐시를 쓰면 먼저 풀린 소스의 수정 시각이 다른 커밋의 산출물보다 오래돼 Cargo가 그 산출물을 다시 사용할 수 있습니다. CI의 새 체크아웃과 일반적인 단일 작업 디렉터리 빌드는 위의 기본 명령으로 진행하면 됩니다.

포크의 Git 이력을 오프라인으로 전달하려면 `mkdir -p target/dist` 후 `git bundle create target/dist/ruca-source.bundle main`을 실행합니다. 받은 쪽에서 `git clone -b main ruca-source.bundle ruca`를 실행하면 원본 체크아웃과 독립된 빌드 작업공간이 생깁니다.
