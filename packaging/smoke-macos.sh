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
mkdir "$tmp/mount" "$tmp/zip" "$tmp/work"
hdiutil attach -readonly -noautoopen -nobrowse -mountpoint "$tmp/mount" "$dmg"
mounted=1
pkgutil --expand-full "$prefix.pkg" "$tmp/pkg"
ditto -xk "$prefix.zip" "$tmp/zip"
app='ruca.app'
reference="$tmp/mount/$app/Contents/MacOS"
python3 - "$tmp/pkg/PackageInfo" <<'PYMETA'
import sys, xml.etree.ElementTree as ET

assert ET.parse(sys.argv[1]).getroot().get("identifier") == "app.ruca.desktop.pkg"
PYMETA
for directory in "$tmp/mount" "$tmp/zip" "$tmp/pkg/Payload/Applications"; do
    codesign --verify --deep --strict "$directory/$app"
    for file in Geist-OFL.txt JetBrainsMono-OFL.txt SymbolsNerdFontMono-OFL.txt FONT-NOTICES.txt; do
        cmp "$tmp/mount/$app/Contents/Resources/$file" "$directory/$app/Contents/Resources/$file"
    done
    plist="$directory/$app/Contents/Info.plist"
    [ "$(plutil -extract CFBundleName raw -o - "$plist")" = ruca ]
    [ "$(plutil -extract CFBundleIdentifier raw -o - "$plist")" = app.ruca.desktop ]
    [ "$(plutil -extract CFBundleExecutable raw -o - "$plist")" = ruca-desktop ]
    for tool in ruca ruca-desktop ruca-host ruca-remote ruca-session ruca-update; do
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
