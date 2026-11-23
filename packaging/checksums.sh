#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
cd "${1:-${CARGO_TARGET_DIR:-target}/dist}"
tmp=$(mktemp .checksums.XXXXXXXX)
trap 'rm -f "$tmp"' EXIT
if command -v sha256sum >/dev/null 2>&1; then set -- sha256sum; else set -- shasum -a 256; fi
for file in *; do
    if [ -f "$file" ] && [ "$file" != SHA256SUMS ]; then
        "$@" "$file" >> "$tmp"
    fi
done
[ -s "$tmp" ]
chmod 644 "$tmp"
mv "$tmp" SHA256SUMS
