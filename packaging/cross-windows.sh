#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
target=x86_64-pc-windows-gnu
vendor=$(cargo metadata --locked --format-version=1 --filter-platform "$target" | python3 -c '
import json, pathlib, sys
pkg = next(p for p in json.load(sys.stdin)["packages"] if p["name"] == "libsodium-sys-stable")
print(pathlib.Path(pkg["manifest_path"]).with_name("LATEST.tar.gz"))
')
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
tar -xzf "$vendor" -C "$stage"
# Autoconf uses the MinGW host triplet. The crate's fallback binary targets a newer Windows CRT.
(cd "$stage/libsodium-stable" &&
    ./configure --host=x86_64-w64-mingw32 --prefix="$stage/sodium" \
        --disable-shared --enable-static --disable-ssp --disable-dependency-tracking &&
    make -j"${CARGO_BUILD_JOBS:-2}" install)
SODIUM_LIB_DIR="$stage/sodium/lib" cargo desktop-release --target "$target"
