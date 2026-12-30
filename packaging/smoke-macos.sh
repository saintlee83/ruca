#!/bin/sh
set -eu
dmg=${1:?pass the packaged dmg path}
prefix=${dmg%.dmg}
tmp=$(mktemp -d)
mounted=
cleanup() {
    if [ -n "$mounted" ]; then
        hdiutil detach "$tmp/mount" || hdiutil detach -force "$tmp/mount" || return 1
    fi
    rm -rf "$tmp"
}
trap cleanup EXIT
mkdir "$tmp/mount" "$tmp/zip" "$tmp/work" "$tmp/in-place"
hdiutil attach -readonly -noautoopen -nobrowse -mountpoint "$tmp/mount" "$dmg"
mounted=1
pkgutil --expand-full "$prefix.pkg" "$tmp/pkg"
# Exercise the desktop's non-elevated path and compare the resulting bundle too.
# Use an intermediate file here so sh checks both tar exit statuses.
/usr/bin/tar -tf - <"$prefix.pkg" >"$tmp/package-files"
test "$(LC_ALL=C sort "$tmp/package-files")" = "$(printf '%s\n' Bom PackageInfo Payload)"
/usr/bin/tar -xOf - Payload <"$prefix.pkg" >"$tmp/payload"
/usr/bin/tar -xf - --no-same-owner -C "$tmp/in-place" Applications/ruca.app <"$tmp/payload"
ditto -xk "$prefix.zip" "$tmp/zip"
app='ruca.app'
reference="$tmp/mount/$app/Contents/MacOS"
# Check both Finder's icon and the 256px icon the desktop loads at runtime.
iconutil -c iconset "$tmp/mount/$app/Contents/Resources/ruca.icns" -o "$tmp/ruca.iconset"
for size in 16 32 128 256 512; do
    for scale in '' @2x; do
        test -s "$tmp/ruca.iconset/icon_${size}x${size}${scale}.png"
    done
done
cmp "$(dirname "$0")/../crates/ruca-desktop/assets/ruca-macos.png" "$tmp/ruca.iconset/icon_256x256.png"
python3 - "$tmp/pkg/PackageInfo" <<'PYMETA'
import sys, xml.etree.ElementTree as ET

assert ET.parse(sys.argv[1]).getroot().get("identifier") == "app.ruca.desktop.pkg"
PYMETA
for directory in "$tmp/mount" "$tmp/zip" "$tmp/pkg/Payload/Applications" "$tmp/in-place/Applications"; do
    codesign --verify --deep --strict "$directory/$app"
    for file in ruca.icns Geist-OFL.txt JetBrainsMono-OFL.txt SymbolsNerdFontMono-OFL.txt FONT-NOTICES.txt \
        THIRD-PARTY-LICENSES.txt; do
        cmp "$tmp/mount/$app/Contents/Resources/$file" "$directory/$app/Contents/Resources/$file"
    done
    plist="$directory/$app/Contents/Info.plist"
    [ "$(plutil -extract CFBundleIconFile raw -o - "$plist")" = ruca.icns ]
    [ "$(plutil -extract CFBundleName raw -o - "$plist")" = ruca ]
    [ "$(plutil -extract CFBundleIdentifier raw -o - "$plist")" = app.ruca.desktop ]
    [ "$(plutil -extract CFBundleExecutable raw -o - "$plist")" = ruca-desktop ]
    [ "$(plutil -extract CFBundleURLTypes.0.CFBundleURLSchemes.0 raw -o - "$plist")" = ruca ]
    minimum=$(plutil -extract LSMinimumSystemVersion raw -o - "$plist")
    for tool in ruca ruca-desktop ruca-host ruca-remote ruca-session ruca-update; do
        [ "$(xcrun vtool -show-build "$directory/$app/Contents/MacOS/$tool" | awk '$1 == "minos" { print $2 }')" = "$minimum" ]
        cmp "$reference/$tool" "$directory/$app/Contents/MacOS/$tool"
    done
done
for tool in ruca ruca-host ruca-remote ruca-session ruca-update; do
    case "$("$reference/$tool" --version)" in "$tool "*) ;; *) echo "Unexpected version label for $tool" >&2; exit 1;; esac
done
export RUCA_HOME="$tmp/profile"
"$reference/ruca" repo add --kind folder --path "$tmp/work" >/dev/null
"$reference/ruca" repo list --json | python3 -c \
    'import json,sys; assert json.load(sys.stdin)["result"]["repos"][0]["path"] == sys.argv[1]' \
    "$(cd "$tmp/work" && pwd -P)"
echo 'The DMG, PKG and ZIP contain the same signed executables. The packaged CLI registered a workspace.'
