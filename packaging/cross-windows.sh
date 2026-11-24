#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
case "$#:${1:-}" in
    0:) build_alias=desktop-release ;;
    1:--headless) build_alias=headless-release ;;
    1:--backend) build_alias=backend-release ;;
    *) echo "usage: $0 [--headless|--backend]" >&2; exit 2 ;;
esac
target=x86_64-pc-windows-gnu
vendor=$(cargo metadata --locked --format-version=1 --filter-platform "$target" | python3 -c '
import json, pathlib, sys
pkg = next(p for p in json.load(sys.stdin)["packages"] if p["name"] == "libsodium-sys-stable")
print(pathlib.Path(pkg["manifest_path"]).with_name("LATEST.tar.gz"))
')
cc=x86_64-w64-mingw32-gcc
set -- --disable-shared --enable-static --disable-ssp --disable-dependency-tracking
cache_key=$(
    {
        sha256sum < "$vendor"
        "$cc" -v 2>&1
        printf '%s\n' "$@" "${CFLAGS:-}" "${CPPFLAGS:-}" "${LDFLAGS:-}"
    } | sha256sum | cut -d' ' -f1
)
libdir="${CARGO_TARGET_DIR:-$root/target}/$target/libsodium/$cache_key"
mkdir -p "$libdir"
libdir=$(cd "$libdir" && pwd)
if [ ! -f "$libdir/libsodium.a" ]; then
    stage=$(mktemp -d "$libdir/build.XXXXXXXX")
    trap 'rm -rf "$stage"' EXIT
    tar -xzf "$vendor" -C "$stage"
    # Autoconf uses the MinGW host triplet. The fallback binary targets a newer Windows CRT.
    (cd "$stage/libsodium-stable" &&
        CC="$cc" AR=x86_64-w64-mingw32-ar RANLIB=x86_64-w64-mingw32-ranlib \
            ./configure --host=x86_64-w64-mingw32 --prefix="$stage/sodium" "$@" &&
        make -j"${CARGO_BUILD_JOBS:-2}" install)
    mv "$stage/sodium/lib/libsodium.a" "$libdir/libsodium.a"
fi
SODIUM_LIB_DIR="$libdir" cargo "$build_alias" --target "$target"
