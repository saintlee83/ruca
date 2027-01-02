# ruca for Android and iOS

Android and iOS use the same Rust application and v2 RPC client. The operating system provides a WebView, secure storage and link handling. The local WebView renders Rust-generated views. Its network access is disabled by the content security policy. Pinned encrypted host connections run in Rust.

The `ruca-mobile` crate produces `libruca_mobile.so` for Android and `libruca_mobile.a` for iOS. The iOS bridging header keeps the existing `orca_mobile_*` C symbols.

## Pair a phone

1. Start the Rust host and issue a mobile invite. The host identity file preserves device registrations across restarts. For direct pairing, use a LAN address the phone can reach. A relay invite connects through the cell specified by the host. [Host instructions](../ruca-host/README.md)
2. Open the mobile pairing link with ruca, or paste it into **Mobile pairing link or code**. Tap **Pair**. The phone checks the pinned host key and the scope reported by the authenticated host. The paired view shows **Direct connection** or **Via relay**.
3. Tap **Status**, **Projects** or **Worktrees** to query the host. **Activity** shows session names and states for registered workspaces when the host starts with `--share-activity`. These controls are read-only.
4. **Forget host** removes the credential from this phone. The host's revoke command invalidates a mobile device at the host.

The app registers both `ruca://pair` and existing `orca://pair` links. Android and iOS use the application ID `dev.ruca.mobile`. The OS may keep a previous installation’s private pairing record in its old application sandbox. If ruca opens on the pairing screen, issue a new mobile invite and pair the phone again.

Open **Saved hosts** to select, rename or forget a host, or pair another. The protected catalog holds up to 32 separate hosts. An existing single-host record is promoted on the next update. For hosts advertising ticket exchange, it records the pending replacement credential before sending the exchange RPC. A restart during pairing exposes **Finish pairing**, which retries the same exchange. Android encrypts the record using an Android Keystore AES-GCM key and an atomic file in the no-backup directory. iOS keeps the record in a non-synchronizing, when-unlocked, device-only Keychain item. The WebView receives display data and the pairing link being entered. The saved device and relay credentials stay in native storage. Pairing links opened by the system require an explicit tap on **Pair**.

## Read a shared artifact

Tap **Artifacts** on the selected host. The owner must [select an active public link for this phone](../ruca-host/README.md#select-existing-links-for-a-phone). An older host or a phone with no selection shows an unavailable message. An empty page means no active links were returned.

Choose **Read preview** to see static text from the first 64 KiB of the selected HTML or Markdown revision. The phone shows a shortening notice when the text is incomplete. Use **Back to list** to return to the same page, **Next page** for more rows and **Artifacts** to refresh from the start. The phone checks access on every request. A changed revision requires a new selection.

These are snapshots. Refresh to check for early withdrawals. The display drops expired rows using the phone clock and clears document content when the app leaves the foreground. The host enforces expiry on its own clock. The app does not save document text in the host catalog or load embedded resources. The public URL delivered to the paired client is a separate means of access. Ask the host owner to withdraw that link if it should no longer work.

**Forget host…** names the selected host and its address. Confirm only that host. Switching or renaming it invalidates the earlier choice.

## Android

Build with Rust 1.95, JDK 17 or 21, Android SDK 35, Build Tools 35.0.0 and NDK 27.2.12479018. The Gradle wrapper runs Cargo for ARM64 phones and x86-64 emulators. Android 8.0 or later is required.

```sh
rustup target add aarch64-linux-android x86_64-linux-android
cargo install --locked cargo-ndk --version 4.1.2
cd crates/ruca-mobile/android
./gradlew :app:assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

Set the Android SDK location through `ANDROID_HOME` or Android Studio's `local.properties`. Pass `-PrucaNdkVersion=<installed version>` to use a different installed NDK revision. Release signing requires your Android signing key.

From the workspace root, `./packaging/mobile.sh android-bundle` builds the unsigned release App Bundle for both ABIs in `target/dist/`. Use `./packaging/mobile.sh android` for a debug APK you can install directly.

## iOS

Install Xcode with its iOS device and simulator SDKs. The app targets iOS 15 or later.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
open crates/ruca-mobile/ios/ruca.xcodeproj
```

On an Intel Mac, use `x86_64-apple-ios` for the simulator. Choose **ruca** and an iPhone simulator in Xcode. For a physical device, choose your Apple development team in Signing & Capabilities. Allow local network access when pairing over Wi-Fi. The Xcode build phase compiles the Rust library for the selected device or simulator architecture.

## Checks

```sh
cargo test --locked -p ruca-mobile -p ruca-remote -p ruca-host
```

The Ubuntu workspace check also loads the native library and exchanges a disposable invitation with a local host. To repeat this check on Linux or macOS, run the following commands from the repository root. To exercise page navigation and automatic expiry too, append `--browser /path/to/chromium` to the Python command. The browser uses a fresh temporary profile.

```sh
cargo build --locked -p ruca-mobile -p ruca-host -p ruca-cli
python3 -B crates/ruca-mobile/tests/paired.py
```

The host tests exercise mobile pairing, ticket replacement, reconnecting to a restarted host and revocation over real loopback WebSockets. Mobile tests check the private credential boundary, HTML escaping and recovery from an unreadable record. [Mobile build workflow](../../.github/workflows/mobile.yml)

Run `./packaging/mobile.sh ios-simulator` for a Debug simulator ZIP. Xcode signs the app locally so the simulator Keychain can store paired hosts. Run `./packaging/mobile.sh ios-device` for an unsigned arm64 Release app ZIP. Both commands write to `target/dist/`. Installing on a physical device requires signing and provisioning for that device.
