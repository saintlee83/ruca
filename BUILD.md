# Build Ruca

Run commands from the repository root. Rustup selects Rust 1.95.0, rustfmt, and Clippy from `rust-toolchain.toml`. The repository tracks `Cargo.lock`, and local, CI, and release commands use `--locked` to select the same dependencies. The build requires neither the upstream `orca/` checkout, Electron, nor Node.js.

## Build targets

| Purpose | Command | Default output |
| --- | --- | --- |
| Default CLI development build | `cargo build --locked` | `target/debug/ruca` |
| Run the desktop app in development | `cargo app` | Native IDE |
| Headless tests and lint | `cargo backend-test`, `cargo backend-lint` | Tests and warning checks for the CLI, host, services, and shared libraries |
| Headless release build | `cargo backend-release` | Four headless tools, the update CLI, and five cloud executables |
| Host without a GUI | `cargo headless-release` | Four CLI, host, remote query, and session executables in `target/release/` |
| Desktop release build | `cargo desktop-release` | Six desktop tools in `target/release/` |
| Cloud services | `cargo cloud-release` | Five cloud executables in `target/release/` |
| Browser client | Activate the Emscripten SDK, then run `crates/ruca-web/build.sh` | HTML, JavaScript, and WebAssembly in `target/ruca-web/` and `target/dist/ruca-web-<version>.zip` |
| Full workspace build | `cargo build --locked --workspace` | Binaries and libraries supported on the host OS |
| Rust API documentation | `cargo doc --locked --workspace --no-deps` | `target/doc/<crate>/index.html` |
| Offline usage and build guide | `python3 docs/build.py` | `target/guide/index.html`, `target/dist/ruca-guide-<version>.zip` |
| Android APK | `./packaging/mobile.sh android` | `target/dist/ruca-mobile-<version>-debug.apk` |
| Android release App Bundle | `./packaging/mobile.sh android-bundle` | `target/dist/ruca-mobile-<version>-unsigned.aab` |
| iOS device release | `./packaging/mobile.sh ios-device` | `target/dist/ruca-mobile-<version>-ios-device-arm64-unsigned.zip` |
| iOS simulator | `./packaging/mobile.sh ios-simulator` | `target/ios-simulator/<architecture>/ruca.app` and a ZIP in `target/dist/` |

Windows executables use the `.exe` extension. Cargo packages use `ruca-*` names. Rust imports use underscores, as in `ruca_workspace`. The repository’s Cargo aliases define which packages each build command selects. To test one package, run a command such as `cargo test --locked -p ruca-workspace`. [Cargo aliases](.cargo/config.toml) · [Workspace definition](Cargo.toml)

| Cargo package | Output or purpose |
| --- | --- |
| `ruca-cli`, `ruca-desktop` | `ruca`, `ruca-desktop` |
| `ruca-host`, `ruca-remote` | `ruca-host`, `ruca-remote`, and the client library |
| `ruca-sessions`, `ruca-update` | `ruca-session`, `ruca-update`, and libraries shared with the desktop app |
| `ruca-relay-ingress`, `ruca-relay-edge`, `ruca-push-gateway`, `ruca-connector-wake` | Ingress, cell, director, push, connector wake, and fence broker |
| `ruca-workspace`, `ruca-terminal` | Project storage, Git, PTYs, and TUI agents |
| `ruca-transport`, `ruca-relay-client`, `ruca-push-contract` | Codecs, encrypted frames, relay client, and push contract |
| `ruca-artifacts`, `ruca-env` | Artifact documents, publishing, and shared runtime environment configuration |
| `ruca-mobile` | Native shared library for Android and static library for iOS |
| `ruca-web` | Rust WebAssembly library for pairing and queries in a browser tab |

## Desktop prerequisites

- **macOS** requires Xcode Command Line Tools and Git. The IDE uses the system WebKit. iOS targets require the full Xcode installation with the iPhone SDK.
- **Windows** native builds require Visual Studio C++ Build Tools, the Windows SDK, and the MSVC Rust target. Browser windows use the Microsoft Edge WebView2 Runtime.
- **Debian and Ubuntu** full builds require a C/C++ linker, pkg-config, Git, WebKitGTK 4.1, and the GTK, X11, Wayland, and OpenGL development libraries. Running under X11 also requires `libxkbcommon-x11-0`.

```sh
sudo apt-get update
sudo apt-get install -y build-essential git pkg-config libwebkit2gtk-4.1-dev \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-0 libgl1-mesa-dev \
  libx11-dev libxi-dev libxcursor-dev libxrandr-dev openssl
```

Run `rustup target add` to install the Rust standard library for a target. Cross-compiling to another OS also requires its C linker and SDK. CI provides native builds on the operating systems the packages target. [Desktop CI](.github/workflows/rust.yml)

Before upgrading the backend, stop all active Ruca hosts and sessions and back up the profile so you can roll back. The current chat SQLite schema is v7. Ruca migrates older profiles through each schema version in order when it opens them. Restore the pre-upgrade profile backup if you roll back. SSH display names and connection approvals are available in binaries that support those catalog fields.

On headless servers, install Rust and C/C++ build tools, then run `cargo headless-release`. The Rust CLI uses QuickJS to run ES modules from upstream plugins. The Rust host links libgit2 with network transports disabled for remote Git queries. Extract the archive, register a project with `ruca`, and issue a pairing link with `ruca-host`. Git operations use the Git executable on the server. [Run the host](crates/ruca-host/README.md)

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

On Linux, you can also test browser requests between two test windows and a matching host on the loopback interface. This check needs the host binary from the same build. It uses a temporary profile and checks refusal, cancellation and approval of a blank tab without loading any website.

```sh
cargo build --locked --workspace --bin ruca-host
cargo test --locked --workspace --bin ruca-desktop -- --ignored --exact remote::tests::paired::browser_decisions_between_windows
```

Use the commands below to build and verify without the app. The `backend-release` alias selects 16 of the 19 workspace crates and builds 10 headless executables. Install Git and the OpenSSL CLI to run the integration tests that use temporary repositories and local TLS. Some of them look at what happens while no way to pull is set, so they fail if your own Git configuration sets `pull.rebase` or `pull.ff`. Git for Windows sets the first.

```sh
cargo backend-lint
cargo backend-test
cargo backend-release
CARGO_TARGET_DIR="$PWD/target/backend" python3 packaging/headless.py --backend target/release
CARGO_TARGET_DIR="$PWD/target/backend" python3 docs/build.py
python3 packaging/smoke-backend.py target/backend/dist
./packaging/checksums.sh target/backend/dist
```

Packaging checks the executable format and CPU architecture of each binary. For cross-builds, pass the same target triple to `--target` that you used with Cargo.

This working copy stores verified builds by source commit under `target/ruca/checkpoints/`. The `afcf770` build supplies five packages for macOS and Linux ARM64 and x64, and Windows x64. Verification matched each package’s 10 executables against the build output. There were 552 distinct passing tests on macOS ARM64 and 551 on Linux ARM64. Windows executables ran under Wine. To recheck the local build and evidence files, run the command below from the repository root.

The `afcf770` Linux x64 package queried Linear issues and workspaces and GitLab issues and MRs over real OpenSSH and direct pairing. Documents and input values for 98 Linear requests were checked against the official schema. A later commit, `06bcd4f`, fixes MR creation by a self-hosted GitLab owner so the request uses the numeric project ID throughout. See `target/ruca/checkpoints/afcf770/README.md` for the package and feature verification records.

```sh
(cd target/ruca/checkpoints/afcf770 && shasum -a 256 -c SHA256SUMS)
```

The later headless release `d5f06c3` also supplies 10 executables on each of the same five platforms. The macOS ARM64 and Linux x64 packages ran over direct connections and real OpenSSH. There were 571 distinct passing tests on macOS ARM64 and 570 on Linux ARM64, including PostgreSQL 17, tmux, and memory pressure tests. The records include both initial Linux timeouts and the retry results. Windows x64 ran under Wine. The save checks rejected existing-file replacement and preserved the original, and passed new-file saves and uploads. See `target/ruca/checkpoints/d5f06c3/README.md` for the release and verification records.

The headless release `25b1080` contains 10 executables each for macOS ARM64 and x64, Linux ARM64 and x64, and Windows x64, plus a Git bundle from the same commit. There were 613 distinct passing Rust tests on macOS ARM64 and 614 on Linux ARM64. The test installed and started a signed Linux guest over real OpenSSH and verified 65,555 bytes on a new connection. Jira and GitLab mutations and webhook deletion ran against isolated services. Windows ran under Wine, and the WSL guest installer ran in a simulated Linux environment. See `target/ruca/checkpoints/25b1080/README.md` for packages and verification.

The headless release `164167a` includes 50 executables across five platforms and an independent Git bundle. There were 642 distinct passing tests on macOS ARM64 and 643 on Linux ARM64. The SSH test installed a signed package on Linux, reconnected by environment name, and refreshed credentials. Windows x64 ran under Wine. The first concurrent conversation import into a new profile hit a SQLite lock once, and retrying the same ZIP passed. Commit `40252b6` serializes initialization. Verification with the updated Windows executable covered 30 concurrent requests on both new and existing profiles. See `target/ruca/checkpoints/164167a/README.md` and `target/ruca/checkpoints/827f8b5/verification/windows-overlap.json` for the local records.

Builds from `main` also support the features added after those packages, including Linear issue comments and replies, edits to estimates and due dates, active-terminal queries, GitLab issue creation and fork MR merges, standard fields on the Jira creation form, and approved folder moves and recursive deletion. Paired clients can edit GitHub issue types and Linear task properties, read approved GitHub Projects v2 views, and look up checkout paths by Git branch. Ruca can also discover SSH targets, verify login, install and register a host for the first time, and reconnect by the same environment name after restart. [Feature coverage](docs/remaining-features.md)

The commands above place an archive containing 10 headless executables and the guide in `target/backend/dist/`. If the directory contains archives for multiple platforms, the smoke test selects the one for the current machine. It uses the extracted binaries and a disposable test key to verify signed backend installation and retry, plugin settings, paired permissions, chat titles and edit holds, notebook creation and guarded file writes. The smoke test runs in an isolated profile and needs no provider account. To check a particular architecture or version, pass the archive path directly. [Headless commands](crates/ruca-cli/README.md) · [Host permissions](crates/ruca-host/README.md) · [Headless release CI](.github/workflows/backend.yml)

Two relay director tests need a PostgreSQL database. With Docker running, run `./packaging/test-director-postgres.sh` to run the relay tests, including those two cases, against PostgreSQL 17 on a temporary loopback port. The script creates test-only roles and a database container and cleans up afterward. For release mode, run `./packaging/test-director-postgres.sh --release`. Ubuntu x64 backend CI runs the same script.

Validate the complete set of Linear request documents against the official SDK schema. Install `graphql-core==3.2.6` in Python, download the pinned `schema.graphql`, and run `python3 packaging/test-linear-schema.py /path/to/schema.graphql`. The verified schema’s SHA-256 is `e1320809eee99cfb76a0d12811d82b96a02381a30d7cef1845a1f92fddbd2658`. [Official Linear schema](https://github.com/linear/linear/blob/2ca00918e3ae699a0aa1a6b07330b433397cd201/packages/sdk/src/schema.graphql)

Git, PTY, SQLite, WebSocket, and TLS integration tests create temporary projects and profiles. Some TLS tests invoke the OpenSSL CLI. To check the Linux desktop and browser on an isolated X11 display, install `dbus-daemon`, `fuse3`, `xvfb`, `xdotool`, `xauth`, and Python 3, then run the commands below.

```sh
cargo desktop-release
./packaging/smoke-linux.sh target/release
```

## Installers

| Target | Packaging command | Output |
| --- | --- | --- |
| macOS | `./packaging/package.sh` | `target/dist/ruca-<version>-<architecture>.{pkg,dmg,zip}` |
| Debian and Ubuntu | `./packaging/package.sh` | `target/dist/ruca_<version>_<architecture>.deb` |
| Linux RPM and AppImage | Run `./packaging/linux-extra.sh target/dist/*.deb` on Linux with the same architecture | `.rpm` and `.AppImage` next to the DEB |
| Windows x64 | Run `cargo desktop-release` on Windows, copy the six EXEs to Linux, and run `./packaging/windows.sh <exe-directory>` and `./packaging/nsis.sh <exe-directory>` | `target/dist/ruca-<version>-windows-x64.msi`, `*-windows-x64-setup.exe` |
| Headless tools | Run `cargo headless-release` followed by `python3 packaging/headless.py target/release` | `target/dist/ruca-headless-<version>-<platform>.tar.gz`, or ZIP on Windows |

The `package.sh` script builds and packages the software. It uses codesign, pkgbuild, ditto, and hdiutil on macOS, and dpkg-deb on Linux. Both environments require Python 3. For an Intel macOS package, run `rustup target add x86_64-apple-darwin`, then `CARGO_BUILD_TARGET=x86_64-apple-darwin ./packaging/package.sh`. The macOS app and its bundled tools are ad hoc signed unless you set an identity. To package finished executables without building, pass their directory. Every package gets `THIRD-PARTY-LICENSES.txt`, which `packaging/licenses.py` makes from the locked crates. [Signing, notarization and releases](docs/releasing.md)

Linux builders assembling Windows installers need Cargo, `wixl`, `msitools`, `nsis`, and Python 3.11 or later. Both installers include the Microsoft WebView2 loader DLL and license pinned by Cargo. Browser windows use the Edge WebView2 Runtime installed on the PC. CI packages the Windows MSVC build. To also build Windows executables on Linux, install the MinGW-w64 C/C++ compiler, binutils, and make, then use the commands below. This path compiles the Cargo-pinned libsodium source for the target Windows runtime. Build the four headless tools with `./packaging/cross-windows.sh --headless` or all non-app executables with `./packaging/cross-windows.sh --backend`.

```sh
rustup target add x86_64-pc-windows-gnu
./packaging/cross-windows.sh
./packaging/windows.sh target/x86_64-pc-windows-gnu/release
./packaging/nsis.sh target/x86_64-pc-windows-gnu/release
```

Public distribution requires the publisher’s credentials for Apple Developer ID, notarization, Windows Authenticode, and mobile store signing. [Make a release](docs/releasing.md) · [Publish a signed update feed](crates/ruca-update/README.md)

After collecting the release files, run `./packaging/checksums.sh` on macOS or Linux to create `SHA256SUMS` beside them. In the received directory, run `shasum -a 256 -c SHA256SUMS` or `sha256sum -c SHA256SUMS` to verify the transferred bytes.

Debian packaging uses `dpkg-shlibdeps` from `dpkg-dev` to determine shared libraries and minimum versions for the six executables. Inspect the actual package requirements with `dpkg-deb -f <package.deb> Depends`. The RPM and AppImage builders use `rpm`, `squashfs-tools`, and `curl`. AppImage also uses the host’s GTK 3, WebKitGTK 4.1, and graphics libraries. In Debian 12 amd64 and arm64 artifacts, the minimum verified glibc is 2.35 for desktop and 2.34 for headless tools. The upstream distribution baseline is glibc 2.31 for desktop and 2.28 for the server. [Linux package dependencies and execution](packaging/linux-extra.md) · [Upstream glibc check](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/config/scripts/native-build/linux/verify-linux-glibc-floor.cjs)

## Web, mobile, and cloud

The browser client uses Emscripten 4.0.22 and the Rust `wasm32-unknown-emscripten` target. Serve the build directory with `python3 -m http.server --bind 127.0.0.1 --directory target/ruca-web 8787` and enter a runtime link. Host authentication and encryption use the same Rust code as the native clients. [Build and run the web client](crates/ruca-web/README.md)

The Android project builds `arm64-v8a` and `x86_64` with the Gradle Wrapper, JDK 17 or 21, Android SDK 35, Build Tools 35.0.0, NDK 27.2.12479018, and cargo-ndk 4.1.2. The iOS Xcode build phase links the Rust library for the target SDK. Use the commands below to check iOS SDK selection on macOS. Verify the full app in the iOS simulator or on a device. [Mobile tools and commands](crates/ruca-mobile/README.md) · [Mobile CI](.github/workflows/mobile.yml)

To run Gradle directly, open `crates/ruca-mobile/android` and run `./gradlew :app:assembleDebug` for an installable APK or `./gradlew :app:bundleRelease` for an AAB with the optimized Rust library. Gradle writes `app/build/outputs/apk/debug/app-debug.apk` and `app/build/outputs/bundle/release/app-release.aab`, respectively. Publisher signing is a separate step. To install on an iPhone, open `crates/ruca-mobile/ios/ruca.xcodeproj` in Xcode and select a development team and device.

```sh
xcode-select -p
xcrun --sdk iphonesimulator --show-sdk-path
xcrun simctl list devices available
```

Cloud images include ingress, the relay cell and director, push, connector wake, and the fence broker. Select the service command when running the shared image. CI builds images for Linux amd64 and arm64 and verifies them in isolated containers. Loading an image with `docker load -i ruca-cloud-<version>-linux-<architecture>.tar.gz` restores its `ruca-cloud:<version>-<architecture>` tag. [Relay containers and configuration](crates/ruca-relay-edge/README.md) · [Push provider setup](crates/ruca-push-gateway/README.md) · [Cloud image CI](.github/workflows/cloud.yml)

```sh
./packaging/build-cloud.sh -t ruca-cloud:local
./packaging/smoke-cloud.sh ruca-cloud:local
```

## Upstream distribution and remaining gaps

| Upstream deliverable | Current Rust scope |
| --- | --- |
| Desktop installers and the `orcad` server distribution | Desktop packages for macOS, Linux, and Windows and headless host tools. Signed Linux SSH and WSL guest tools can be installed. Native Windows WSL service validation, upstream server templates, and compatibility with per-OS input and notification helpers remain open. |
| Browser IDE, mobile web bundles, and documentation site | The Rust WebAssembly client shows runtime status, projects, worktrees, and activity. Rustdoc generates HTML and ZIP guides for the fork. The upstream browser editor and terminal, standalone mobile web, and the full upstream documentation port remain open. |
| Cloud workers and storage | Multi-cell assignment directory, cell, ingress, push, connector wake, and a self-hosted fence broker are available. Managed infrastructure automation, live session migration, and PostgreSQL deployment remain open. |
| Public release channels | Local installers and tools to sign the update feed are available. Publishing to the upstream Homebrew channel and mobile stores, and deploying to production cloud infrastructure, are separate operations. |

The upstream baseline is Orca 1.4.214. [Desktop packaging](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/config/electron-builder.config.cjs) · [Web build](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/vite.web.config.ts) · [Upstream cloud apps](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps)

## Build outputs and user data

`target/` holds Cargo build output and local packages. Setting `CARGO_TARGET_DIR` moves both the build cache and the desktop packaging `dist/` directory. Set `RUCA_HOME` separately to choose the Rust profile path. Gradle and Xcode manage their own build directories. Native CI uses `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, and `CARGO_PROFILE_TEST_DEBUG=0` on disposable runners to reduce cache usage. [CI runner specifications](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)

When packaging different snapshots extracted with `git archive`, give each commit its own `CARGO_TARGET_DIR`. With a shared cache, Cargo can reuse outputs from another commit if the extracted source files have older modification times. Fresh CI checkouts and ordinary single-directory builds can use the default commands above.

To transfer the fork’s Git history offline, run `mkdir -p target/dist` and then `git bundle create target/dist/ruca-source.bundle main`. The recipient can run `git clone -b main ruca-source.bundle ruca` to create a build workspace independent of the upstream checkout.
