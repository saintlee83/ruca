#!/bin/sh
set -eu
bins=$(cd -- "${1:?pass the x64 Windows release binary directory}" && pwd)
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
numeric=$(python3 -c 'import re,sys; print(".".join(re.fullmatch(r"(\d+)\.(\d+)\.(\d+)(?:[-+].+)?",sys.argv[1]).groups())+".0")' "$version")
dist="${CARGO_TARGET_DIR:-$root/target}/dist"
mkdir -p "$dist"
dist=$(cd "$dist" && pwd)
stage=$(mktemp -d "$dist/nsis.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
python3 packaging/windows-payload.py "$bins" "$stage"
cp packaging/windows.nsi "$stage/"
(cd "$stage" && makensis -V2 -DVERSION="$version" -DNUMERIC_VERSION="$numeric" windows.nsi)
out="$dist/orca-rust-$version-windows-x64-setup.exe"
mv "$stage/OrcaRustInstall.exe" "$out"
echo "$out"
