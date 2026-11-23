#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
cargo desktop-release
case "$CARGO_TARGET_DIR" in /*) ;; *) CARGO_TARGET_DIR="$root/$CARGO_TARGET_DIR";; esac
version=$("$CARGO_TARGET_DIR/release/orca" --version | awk '{print $NF}')
dest="$CARGO_TARGET_DIR/dist"
mkdir -p "$dest"
stage=$(mktemp -d "$dest/staging.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
payload="$stage/root"

case "$(uname -s)" in
Darwin)
    app="$payload/Applications/Orca Rust.app"
    bindir="$app/Contents/MacOS"
    mkdir -p "$app/Contents/Resources" "$bindir"
    cp packaging/orca.icns LICENSE crates/orca-desktop/assets/Geist-OFL.txt "$app/Contents/Resources/"
    cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>orca-desktop</string>
<key>CFBundleIconFile</key><string>orca.icns</string>
<key>CFBundleIdentifier</key><string>app.orca-rust.desktop</string>
<key>CFBundleName</key><string>Orca Rust</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
    ;;
Linux)
    bindir="$payload/usr/lib/orca-rust"
    mkdir -p "$bindir" "$payload/usr/bin" "$payload/usr/share/applications" \
        "$payload/usr/share/icons/hicolor/256x256/apps" "$payload/usr/share/doc/orca-rust" "$payload/DEBIAN"
    install -m 644 crates/orca-desktop/assets/orca.png "$payload/usr/share/icons/hicolor/256x256/apps/orca-rust.png"
    install -m 644 LICENSE "$payload/usr/share/doc/orca-rust/copyright"
    install -m 644 crates/orca-desktop/assets/Geist-OFL.txt "$payload/usr/share/doc/orca-rust/"
    install -m 644 packaging/orca-rust.desktop "$payload/usr/share/applications/"
    arch=$(dpkg --print-architecture)
    cat > "$payload/DEBIAN/control" <<CONTROL
Package: orca-rust
Version: $version
Architecture: $arch
Maintainer: Orca Rust contributors
Depends: git, libc6, libgcc-s1, libxkbcommon0, libxkbcommon-x11-0, libgl1, libegl1, libx11-6, libwayland-client0, libwebkit2gtk-4.1-0, ca-certificates
Description: Orca Rust workspace IDE, CLI, sessions and direct runtime host
CONTROL
    ;;
*) echo 'Expected macOS or a Debian-compatible builder' >&2; exit 1;;
esac

for binary in orca orca-desktop orca-remote orca-host orca-session orca-update; do
    install -m 755 "$CARGO_TARGET_DIR/release/$binary" "$bindir/$binary"
done

if [ "$(uname -s)" = Darwin ]; then
    plutil -lint "$app/Contents/Info.plist"
    codesign --force --sign - "$app"
    codesign --verify --strict "$app"
    pkgbuild --analyze --root "$payload" "$stage/components.plist"
    plutil -replace 0.BundleIsRelocatable -bool false "$stage/components.plist"
    out="$dest/orca-rust-$version-$(uname -m).pkg"
    pkgbuild --root "$payload" --component-plist "$stage/components.plist" --identifier app.orca-rust.desktop.pkg \
        --version "$version" --install-location / "$stage/release.pkg"
    mv -f "$stage/release.pkg" "$out"
else
    ln -s ../lib/orca-rust/orca "$payload/usr/bin/orca-rust"
    for binary in orca-desktop orca-remote orca-host orca-session orca-update; do
        ln -s "../lib/orca-rust/$binary" "$payload/usr/bin/$binary"
    done
    out="$dest/orca-rust_${version}_$arch.deb"
    dpkg-deb --root-owner-group --build "$payload" "$stage/release.deb"
    mv -f "$stage/release.deb" "$out"
fi
echo "$out"
