#!/bin/sh
set -eu
here=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
target=${CARGO_TARGET_DIR:-"$root/target"}
output=${1:-"$target/ruca-web"}
mkdir -p "$target" "$output"
target=$(cd "$target" && pwd)
export CARGO_TARGET_DIR="$target"
output=$(cd "$output" && pwd)
export AR=emar RANLIB=emranlib NM=emnm
export CC_wasm32_unknown_emscripten=emcc AR_wasm32_unknown_emscripten=emar
export CARGO_ENCODED_RUSTFLAGS
CARGO_ENCODED_RUSTFLAGS=$(python3 - "$root" <<'PYFLAGS'
import os, shlex, sys
from pathlib import Path
flags = os.environ.get("CARGO_ENCODED_RUSTFLAGS")
if flags:
    flags = flags.split(chr(31))
else:
    flags = shlex.split(os.environ.get("RUSTFLAGS", os.environ.get("CARGO_TARGET_WASM32_UNKNOWN_EMSCRIPTEN_RUSTFLAGS", "")))
for directory, alias in [(Path.home(), "home"), (Path(os.environ.get("CARGO_HOME", Path.home()/".cargo")).resolve(), "cargo"), (Path(sys.argv[1]).resolve(), "workspace")]:
    flags.append(f"--remap-path-prefix={directory}={alias}")
print(chr(31).join(flags))
PYFLAGS
)
cargo build --manifest-path "$root/Cargo.toml" --target-dir "$target" --locked --release -p ruca-web --lib --target wasm32-unknown-emscripten
emcc "$target/wasm32-unknown-emscripten/release/libruca_web.a" --no-entry -O2 \
  -sMODULARIZE=1 -sEXPORT_ES6=1 -sENVIRONMENT=web -sDYNAMIC_EXECUTION=0 \
  -sFILESYSTEM=0 -sALLOW_MEMORY_GROWTH=1 -sMAXIMUM_MEMORY=134217728 \
  '-sEXPORTED_FUNCTIONS=["_orca_web_step","_orca_web_release","_malloc","_free"]' \
  '-sEXPORTED_RUNTIME_METHODS=["UTF8ToString","HEAPU8"]' -o "$output/ruca.mjs"
cp "$root/LICENSE" "$output/LICENSE"
cp "$here/static/"* "$output/"
cp "$root/crates/ruca-desktop/assets/Geist.ttf" "$root/crates/ruca-desktop/assets/Geist-OFL.txt" "$output/"
cp "$root/crates/ruca-desktop/assets/ruca.png" "$output/"
python3 "$here/archive.py" "$output"
