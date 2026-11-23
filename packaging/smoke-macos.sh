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
app='Orca Rust.app'
reference="$tmp/mount/$app/Contents/MacOS"
for directory in "$tmp/mount" "$tmp/zip" "$tmp/pkg/Payload/Applications"; do
    codesign --verify --deep --strict "$directory/$app"
    for tool in orca orca-desktop orca-host orca-remote orca-session orca-update; do
        cmp "$reference/$tool" "$directory/$app/Contents/MacOS/$tool"
    done
done
export ORCA_RUST_HOME="$tmp/profile"
"$reference/orca" repo add --kind folder --path "$tmp/work" >/dev/null
"$reference/orca" repo list --json | python3 -c \
    'import json,sys; assert json.load(sys.stdin)["result"]["repos"][0]["path"] == sys.argv[1]' \
    "$(cd "$tmp/work" && pwd -P)"
echo 'The DMG, PKG and ZIP contain the same signed executables. The packaged CLI registered a workspace.'
