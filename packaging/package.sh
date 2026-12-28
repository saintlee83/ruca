#!/bin/sh
# Usage: package.sh [RELEASE_DIR]
# Builds the desktop release and packages it, or packages the finished executables in RELEASE_DIR.
#
# macOS packages are signed ad hoc, unless both identities are set. Then Apple notarizes them too,
# if the key is set. docs/releasing.md says where each value comes from.
#   RUCA_SIGN_IDENTITY       "Developer ID Application: ..."
#   RUCA_INSTALLER_IDENTITY  "Developer ID Installer: ..."
#   RUCA_NOTARY_KEY          file with an App Store Connect API key
#   RUCA_NOTARY_KEY_ID, RUCA_NOTARY_ISSUER
set -eu
[ "$#" -le 1 ] || { echo 'Usage: package.sh [RELEASE_DIR]' >&2; exit 1; }
bins=
[ "$#" -eq 0 ] || bins=$(CDPATH='' cd -- "$1" && pwd)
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
if [ "$(uname -s)" = Darwin ]; then
    identity=${RUCA_SIGN_IDENTITY:-}
    installer=${RUCA_INSTALLER_IDENTITY:-}
    notary_key=${RUCA_NOTARY_KEY:-}
    notary_id=${RUCA_NOTARY_KEY_ID:-}
    issuer=${RUCA_NOTARY_ISSUER:-}
    # Nothing that the build runs has to know them.
    unset RUCA_SIGN_IDENTITY RUCA_INSTALLER_IDENTITY RUCA_NOTARY_KEY RUCA_NOTARY_KEY_ID RUCA_NOTARY_ISSUER
    case "${identity:+1}${installer:+1}/${notary_key:+1}${notary_id:+1}${issuer:+1}" in
        /|11/|11/111) ;;
        *)
            echo 'Set both RUCA_SIGN_IDENTITY and RUCA_INSTALLER_IDENTITY, or neither. To notarize as well,' \
                'set RUCA_NOTARY_KEY, RUCA_NOTARY_KEY_ID and RUCA_NOTARY_ISSUER.' >&2
            exit 1;;
    esac
    [ -z "$notary_key" ] || [ -r "$notary_key" ] || { echo "Cannot read $notary_key" >&2; exit 1; }
    MACOSX_DEPLOYMENT_TARGET=$(plutil -extract LSMinimumSystemVersion raw -o - packaging/Info.plist)
    export MACOSX_DEPLOYMENT_TARGET
fi
[ -n "$bins" ] || cargo desktop-release
release=${bins:-"$CARGO_TARGET_DIR/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}release"}
version=$(cargo metadata --locked --no-deps --format-version=1 | python3 -c \
    'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "ruca-desktop"))')
dest="$CARGO_TARGET_DIR/dist"
mkdir -p "$dest"
stage=$(mktemp -d "$dest/staging.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
payload="$stage/root"

case "$(uname -s)" in
Darwin)
    app="$payload/Applications/ruca.app"
    bindir="$app/Contents/MacOS"
    notices="$app/Contents/Resources"
    mkdir -p "$notices" "$bindir"
    cp packaging/ruca.icns LICENSE "$notices/"
    install -m 644 packaging/Info.plist "$app/Contents/"
    for key in CFBundleShortVersionString CFBundleVersion; do
        plutil -replace "$key" -string "$version" "$app/Contents/Info.plist"
    done
    ;;
Linux)
    payload="$stage/debian/ruca"
    bindir="$payload/usr/lib/ruca"
    notices="$payload/usr/share/doc/ruca"
    mkdir -p "$bindir" "$payload/usr/bin" "$payload/usr/share/applications" "$notices" "$payload/DEBIAN"
    for size in 16 24 32 48 64 128 256 512; do
        icon="packaging/icons/$size.png"
        [ "$size" != 256 ] || icon=crates/ruca-desktop/assets/ruca.png
        install -D -m 644 "$icon" "$payload/usr/share/icons/hicolor/${size}x$size/apps/ruca.png"
    done
    install -m 644 LICENSE "$notices/copyright"
    install -m 644 packaging/ruca.desktop "$payload/usr/share/applications/"
    ;;
*) echo 'Expected macOS or a Debian-compatible builder' >&2; exit 1;;
esac

assets=crates/ruca-desktop/assets
for font in Geist JetBrainsMono SymbolsNerdFontMono; do
    install -m 644 "$assets/$font-OFL.txt" "$notices/"
done
install -m 644 "$assets/README.md" "$notices/FONT-NOTICES.txt"
python3 packaging/licenses.py "$notices/THIRD-PARTY-LICENSES.txt"

for binary in ruca ruca-desktop ruca-remote ruca-host ruca-session ruca-update; do
    install -m 755 "$release/$binary" "$bindir/$binary"
done

if [ "$(uname -s)" = Darwin ]; then
    plutil -lint "$app/Contents/Info.plist"
    sign() {
        if [ -n "$identity" ]; then
            # The agents and shells in the terminals have signatures of their own and WebKit runs web pages in
            # processes of its own, so the hardened runtime needs no right to make or load code here.
            codesign --force --timestamp --options runtime --entitlements packaging/entitlements.plist \
                --sign "$identity" "$1"
        else
            codesign --force --sign - "$1"
        fi
    }
    # Waits for Apple's answer and attaches it, so that a Mac without a network can check it too.
    notarize() { # FILE_TO_SEND WHAT_GETS_THE_TICKET
        xcrun notarytool submit "$1" --wait --key "$notary_key" --key-id "$notary_id" --issuer "$issuer"
        xcrun stapler staple "$2" || {
            echo 'Apple did not accept it. "xcrun notarytool log" with the id above says why.' >&2
            exit 1
        }
    }
    for binary in ruca ruca-remote ruca-host ruca-session ruca-update; do
        sign "$bindir/$binary"
    done
    # This signs ruca-desktop too.
    sign "$app"
    codesign --verify --deep --strict "$app"
    if [ -n "$notary_key" ]; then
        ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/submit.zip"
        notarize "$stage/submit.zip" "$app"
    fi
    pkgbuild --analyze --root "$payload" "$stage/components.plist"
    plutil -replace 0.BundleIsRelocatable -bool false "$stage/components.plist"
    name="ruca-$version-$(lipo -archs "$bindir/ruca-desktop")"
    set -- --root "$payload" --component-plist "$stage/components.plist" --identifier app.ruca.desktop.pkg \
        --version "$version" --install-location /
    [ -z "$installer" ] || set -- "$@" --timestamp --sign "$installer"
    pkgbuild "$@" "$stage/release.pkg"
    ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/release.zip"
    ln -s /Applications "$payload/Applications/Applications"
    hdiutil create -srcfolder "$payload/Applications" -volname 'ruca' -fs HFS+ \
        -format UDZO "$stage/release.dmg"
    [ -z "$identity" ] || codesign --timestamp --sign "$identity" "$stage/release.dmg"
    if [ -n "$notary_key" ]; then
        notarize "$stage/release.pkg" "$stage/release.pkg"
        notarize "$stage/release.dmg" "$stage/release.dmg"
    fi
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
Section: devel
Priority: optional
Depends: $depends
Recommends: xdg-utils, libnotify-bin, fonts-noto-cjk, xdg-desktop-portal, xdg-desktop-portal-gtk | xdg-desktop-portal-backend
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
