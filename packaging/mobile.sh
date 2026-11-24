#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
target=${CARGO_TARGET_DIR:-$root/target}
case "$target" in /*) ;; *) target="$root/$target";; esac
export CARGO_TARGET_DIR="$target"
version=$(cargo metadata --locked --no-deps --format-version=1 | python3 -c \
    'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "orca-mobile"))')
dist="$target/dist"
mkdir -p "$dist"
stage=$(mktemp -d "$dist/.mobile.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT

case "${1:-}" in
android)
    shift
    cd "$root/crates/orca-mobile/android"
    ./gradlew "$@" :app:assembleDebug
    name="ruca-mobile-$version-debug.apk"
    cp app/build/outputs/apk/debug/app-debug.apk "$stage/$name"
    ;;
android-bundle)
    shift
    cd "$root/crates/orca-mobile/android"
    ./gradlew "$@" :app:bundleRelease
    name="ruca-mobile-$version-unsigned.aab"
    cp app/build/outputs/bundle/release/app-release.aab "$stage/$name"
    python3 - "$stage/$name" <<'PY'
import re, sys, zipfile

with zipfile.ZipFile(sys.argv[1]) as bundle:
    if any(re.fullmatch(r"META-INF/(?:[^/]+\.(?:SF|RSA|DSA|EC)|SIG-[^/]+)", path, re.I) for path in bundle.namelist()):
        sys.exit("Expected an unsigned Android App Bundle")
PY
    ;;
ios-simulator|ios-device)
    if [ "$1" = ios-simulator ]; then
        arch=$(uname -m)
        sdk=iphonesimulator
        configuration=Debug
        signing=YES
        name="ruca-mobile-$version-ios-simulator-$arch.zip"
    else
        arch=arm64
        sdk=iphoneos
        configuration=Release
        signing=NO
        name="ruca-mobile-$version-ios-device-$arch-unsigned.zip"
    fi
    xcrun --sdk "$sdk" --show-sdk-path >/dev/null
    product="$target/$1/$arch"
    xcodebuild -project crates/orca-mobile/ios/ruca.xcodeproj -target ruca \
        -configuration "$configuration" -sdk "$sdk" ARCHS="$arch" ONLY_ACTIVE_ARCH=YES \
        CODE_SIGNING_ALLOWED="$signing" OBJROOT="$target/ios-objects/$sdk-$arch" CONFIGURATION_BUILD_DIR="$product" build
    ditto -c -k --keepParent "$product/ruca.app" "$stage/$name"
    ;;
*) echo 'Usage: packaging/mobile.sh {android|android-bundle} [Gradle options] | ios-simulator | ios-device' >&2; exit 2;;
esac
mv "$stage/$name" "$dist/$name"
echo "$dist/$name"
