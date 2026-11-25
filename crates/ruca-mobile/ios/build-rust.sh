#!/bin/sh
set -eu
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
workspace=$(cd "$SRCROOT/../../.." && pwd)
case "$CONFIGURATION" in Release) mode=release; flag=--release;; *) mode=debug; flag=;; esac
set --
for arch in $ARCHS; do
    case "$PLATFORM_NAME/$arch" in
        iphoneos/arm64) target=aarch64-apple-ios ;;
        iphonesimulator/arm64) target=aarch64-apple-ios-sim ;;
        iphonesimulator/x86_64) target=x86_64-apple-ios ;;
        *) echo "Unsupported target $PLATFORM_NAME/$arch" >&2; exit 1 ;;
    esac
    cargo build --locked --manifest-path "$workspace/Cargo.toml" --target-dir "$DERIVED_FILE_DIR/rust" -p ruca-mobile --lib --target "$target" $flag
    set -- "$@" "$DERIVED_FILE_DIR/rust/$target/$mode/libruca_mobile.a"
done
xcrun lipo -create "$@" -output "$BUILT_PRODUCTS_DIR/libruca_mobile.a"
