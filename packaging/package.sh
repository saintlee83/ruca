#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
case "$CARGO_TARGET_DIR" in /*) ;; *) CARGO_TARGET_DIR="$root/$CARGO_TARGET_DIR";; esac
host=$(rustc -vV | sed -n 's/^host: //p')
target=${CARGO_BUILD_TARGET:-$host}
case "$(uname -s)/$target" in
    Darwin/aarch64-apple-darwin|Darwin/x86_64-apple-darwin|Linux/"$host") ;;
    *) echo "Unsupported desktop packaging target: $target" >&2; exit 1;;
esac
cargo desktop-release
release="$CARGO_TARGET_DIR/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}release"
version=$(cargo metadata --locked --no-deps --format-version=1 | python3 -c \
    'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "orca-desktop"))')
dest="$CARGO_TARGET_DIR/dist"
mkdir -p "$dest"
stage=$(mktemp -d "$dest/staging.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
payload="$stage/root"

case "$(uname -s)" in
Darwin)
    app="$payload/Applications/ruca.app"
    bindir="$app/Contents/MacOS"
    mkdir -p "$app/Contents/Resources" "$bindir"
    cp packaging/ruca.icns LICENSE crates/orca-desktop/assets/Geist-OFL.txt "$app/Contents/Resources/"
    cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>ruca-desktop</string>
<key>CFBundleIconFile</key><string>ruca.icns</string>
<key>CFBundleIdentifier</key><string>app.ruca.desktop</string>
<key>CFBundleName</key><string>ruca</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
    ;;
Linux)
    payload="$stage/debian/ruca"
    bindir="$payload/usr/lib/ruca"
    mkdir -p "$bindir" "$payload/usr/bin" "$payload/usr/share/applications" \
        "$payload/usr/share/icons/hicolor/256x256/apps" "$payload/usr/share/doc/ruca" "$payload/DEBIAN"
    install -m 644 crates/orca-desktop/assets/ruca.png "$payload/usr/share/icons/hicolor/256x256/apps/ruca.png"
    install -m 644 LICENSE "$payload/usr/share/doc/ruca/copyright"
    install -m 644 crates/orca-desktop/assets/Geist-OFL.txt "$payload/usr/share/doc/ruca/"
    install -m 644 packaging/ruca.desktop "$payload/usr/share/applications/"
    ;;
*) echo 'Expected macOS or a Debian-compatible builder' >&2; exit 1;;
esac

for binary in ruca ruca-desktop ruca-remote ruca-host ruca-session ruca-update; do
    install -m 755 "$release/$binary" "$bindir/$binary"
    if [ "$(uname -s)" = Darwin ]; then
        codesign --force --sign - "$bindir/$binary"
    fi
done

if [ "$(uname -s)" = Darwin ]; then
    plutil -lint "$app/Contents/Info.plist"
    codesign --force --sign - "$app"
    codesign --verify --deep --strict "$app"
    pkgbuild --analyze --root "$payload" "$stage/components.plist"
    plutil -replace 0.BundleIsRelocatable -bool false "$stage/components.plist"
    name="ruca-$version-$(lipo -archs "$bindir/ruca-desktop")"
    pkgbuild --root "$payload" --component-plist "$stage/components.plist" --identifier app.ruca.desktop.pkg \
        --version "$version" --install-location / "$stage/release.pkg"
    ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/release.zip"
    ln -s /Applications "$payload/Applications/Applications"
    hdiutil create -srcfolder "$payload/Applications" -volname 'ruca' -fs HFS+ \
        -format UDZO "$stage/release.dmg"
    for format in pkg zip dmg; do
        mv -f "$stage/release.$format" "$dest/$name.$format"
        echo "$dest/$name.$format"
    done
else
    arch=$(dpkg --print-architecture)
    printf 'Source: ruca\n\nPackage: ruca\nArchitecture: any\n' > "$stage/debian/control"
    shlibs=$(cd "$stage" && dpkg-shlibdeps -O debian/ruca/usr/lib/ruca/*)
    depends=${shlibs#shlibs:Depends=}
    if [ "$shlibs" = "$depends" ] || ! printf '%s\n' "$depends" | grep -Eq '(^|, )libc6 \(>= [0-9][^() ,]*\)(,|$)'; then
        echo 'dpkg-shlibdeps did not report a minimum libc6 version' >&2
        exit 1
    fi
    # Keep tools and libraries loaded at runtime alongside the ELF dependencies.
    for package in git libxkbcommon0 libxkbcommon-x11-0 libgl1 libegl1 libx11-6 libwayland-client0 libwebkit2gtk-4.1-0 ca-certificates; do
        case ", $depends, " in
            *", $package ("*|*", $package,"*) ;;
            *) depends="${depends:+$depends, }$package" ;;
        esac
    done
    cat > "$payload/DEBIAN/control" <<CONTROL
Package: ruca
Version: $version
Architecture: $arch
Maintainer: ruca contributors
Depends: $depends
Description: ruca workspace IDE, CLI, sessions and direct runtime host
CONTROL
    for binary in ruca ruca-desktop ruca-remote ruca-host ruca-session ruca-update; do
        ln -s "../lib/ruca/$binary" "$payload/usr/bin/$binary"
    done
    out="$dest/ruca_${version}_$arch.deb"
    # Package modes must be independent of the builder's umask.
    find "$payload" -type d -exec chmod 0755 {} +
    chmod 0644 "$payload/DEBIAN/control"
    dpkg-deb --root-owner-group --build "$payload" "$stage/release.deb"
    mv -f "$stage/release.deb" "$out"
    echo "$out"
fi
