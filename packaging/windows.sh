#!/bin/sh
set -eu
bins=$(cd -- "${1:?pass the x64 Windows release binary directory}" && pwd)
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
dist="${CARGO_TARGET_DIR:-$root/target}/dist"
mkdir -p "$dist"
dist=$(cd "$dist" && pwd)
stage=$(mktemp -d "$dist/windows.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
python3 packaging/windows-payload.py "$bins" "$stage"
cp packaging/windows.wxs "$stage/"
(cd "$stage" && wixl -a x64 -D Version="$version" -o release.msi windows.wxs)
msiinfo export "$stage/release.msi" File | grep -q orca-desktop.exe
mv "$stage/release.msi" "$dist/orca-rust-$version-windows-x64.msi"
echo "$dist/orca-rust-$version-windows-x64.msi"
