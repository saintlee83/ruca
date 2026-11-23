# Orca Rust 빌드

저장소 루트에서 실행합니다. Rustup은 `rust-toolchain.toml`의 Rust 1.95.0, rustfmt, Clippy를 선택합니다. `Cargo.lock`을 커밋하고 로컬·CI·배포 명령에서 `--locked`로 같은 의존성을 사용합니다. 원본 `orca/` 체크아웃, Electron, Node.js는 빌드에 필요하지 않습니다.

## 빌드 대상

| 목적 | 명령 | 기본 결과 |
| --- | --- | --- |
| 기본 CLI 개발 빌드 | `cargo build --locked` | `target/debug/orca` |
| 데스크톱 개발 실행 | `cargo app` | 네이티브 IDE 실행 |
| 데스크톱 배포 빌드 | `cargo desktop-release` | `target/release/`의 데스크톱 도구 6개 |
| 클라우드 서비스 빌드 | `cargo cloud-release` | `target/release/`의 서비스 3개 |
| 워크스페이스 전체 빌드 | `cargo build --locked --workspace` | 호스트 OS에서 지원하는 바이너리·라이브러리 |
| Android APK | `cd crates/orca-mobile/android && ./gradlew :app:assembleDebug` | `app/build/outputs/apk/debug/app-debug.apk` |
| iOS 앱 | Xcode에서 `crates/orca-mobile/ios/OrcaMobile.xcodeproj`의 OrcaMobile 대상 빌드 | 선택한 SDK용 `OrcaMobile.app` |

Windows 실행 파일에는 `.exe`가 붙습니다. `cargo app`, `cargo desktop-release`, `cargo cloud-release`의 대상은 저장소의 Cargo 별칭에 정의돼 있습니다. 특정 기능만 검사할 때는 `cargo test --locked -p orca-workspace`처럼 패키지를 선택하면 됩니다. [Cargo 별칭](.cargo/config.toml) · [워크스페이스 정의](Cargo.toml)

| Cargo 패키지 | 산출물 또는 역할 |
| --- | --- |
| `orca-cli`, `orca-desktop` | `orca`, `orca-desktop` |
| `orca-host`, `orca-remote` | `orca-host`, `orca-remote`와 클라이언트 라이브러리 |
| `orca-sessions`, `orca-update` | `orca-session`, `orca-update`와 데스크톱이 공유하는 라이브러리 |
| `orca-relay-ingress`, `orca-relay-edge`, `orca-push-gateway` | 같은 이름의 독립 서비스 |
| `orca-workspace`, `orca-terminal` | 프로젝트 저장소, Git, PTY와 TUI 에이전트 |
| `orca-transport`, `orca-relay-client`, `orca-push-contract` | 코덱, 암호화 프레임, 릴레이 클라이언트, 푸시 계약 |
| `orca-mobile` | Android용 네이티브 공유 라이브러리, iOS용 정적 라이브러리 |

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

## 검사

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Git·PTY·SQLite·WebSocket·TLS 통합 테스트는 임시 프로젝트와 프로필을 만듭니다. 일부 TLS 테스트는 OpenSSL CLI를 실행합니다. Linux 데스크톱과 브라우저를 격리된 X11 화면에서 확인하려면 `xvfb`, `xdotool`, `xauth`, Python 3을 설치한 뒤 다음을 실행합니다.

```sh
cargo desktop-release
./packaging/smoke-linux.sh target/release
```

## 설치 파일

| 대상 | 패키징 방법 | 결과 |
| --- | --- | --- |
| macOS | `./packaging/package.sh` | `target/dist/orca-rust-<버전>-<아키텍처>.pkg` |
| Debian·Ubuntu | `./packaging/package.sh` | `target/dist/orca-rust_<버전>_<아키텍처>.deb` |
| Windows x64 | Windows 빌더에서 `cargo desktop-release` 후 6개 EXE를 한 폴더에 모아 Linux에서 `./packaging/windows.sh <EXE 폴더>` | `target/dist/orca-rust-<버전>-windows-x64.msi` |

`package.sh`는 빌드와 패키지 생성을 함께 실행합니다. macOS에서는 시스템의 codesign과 pkgbuild, Linux에서는 dpkg-deb를 사용합니다. Windows MSI를 조립하는 Linux 빌더에는 `wixl`, `msitools`, Python 3.11 이상이 필요합니다. macOS 개발 빌드에는 ad-hoc 앱 서명을 적용합니다. 공용 배포를 위한 Apple Developer ID·공증, Windows Authenticode 및 모바일 스토어 서명에는 배포자의 자격 증명이 필요합니다. 업데이트 피드 발행 절차는 별도 문서에 있습니다. [서명된 업데이트](crates/orca-update/README.md)

## 모바일과 클라우드

Android 프로젝트는 Gradle Wrapper와 Android SDK 35, 지정된 NDK, JDK 17+, cargo-ndk로 `arm64-v8a`와 `x86_64`를 빌드합니다. iOS 프로젝트의 Xcode 빌드 단계는 대상 SDK에 맞는 Rust 라이브러리를 링크합니다. macOS에서 iOS SDK 선택 상태는 아래 명령으로 확인할 수 있습니다. 전체 앱 검증은 iOS 시뮬레이터나 기기에서 수행합니다. [모바일 도구와 명령](crates/orca-mobile/README.md) · [모바일 CI](.github/workflows/mobile.yml)

```sh
xcode-select -p
xcrun --sdk iphonesimulator --show-sdk-path
xcrun simctl list devices available
```

클라우드 바이너리 빌드에는 운영 자격 증명이 필요하지 않습니다. 컨테이너 레시피는 데스크톱 UI를 제외한 서비스만 빌드합니다. 테스트 실행과 실제 배포는 별도 명령입니다. [릴레이 컨테이너와 설정](crates/orca-relay-edge/README.md) · [푸시 공급자 설정](crates/orca-push-gateway/README.md)

## 산출물과 사용자 데이터

`target/`은 Cargo 빌드 결과와 로컬 패키지 디렉터리입니다. `CARGO_TARGET_DIR`를 설정하면 빌드 캐시와 데스크톱 패키지의 `dist/` 경로가 함께 이동합니다. Rust 프로필 데이터 경로는 `ORCA_RUST_HOME`으로 별도 지정합니다. Gradle과 Xcode는 각자 빌드 디렉터리를 관리합니다. 설치 파일만 다시 만들 때 이미 빌드한 Cargo 결과가 재사용됩니다.
