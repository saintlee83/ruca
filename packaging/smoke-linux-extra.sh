#!/bin/sh
# Check package integrity, original executables and the AppImage launcher under Xvfb.
set -eu
[ "$#" -eq 3 ] || { echo 'Usage: smoke-linux-extra.sh RELEASE.deb RELEASE.rpm RELEASE.AppImage' >&2; exit 1; }
deb=$(realpath -- "$1")
rpm=$(realpath -- "$2")
image=$(realpath -- "$3")
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/deb" "$stage/rpm" "$stage/app" "$stage/launch"
dpkg-deb -x "$deb" "$stage/deb"
rpm -K --nosignature "$rpm"
(cd "$stage/rpm" && rpm2cpio "$rpm" | cpio --quiet -idm)
(cd "$stage/app" && "$image" --appimage-extract >/dev/null)
cd "$stage"
for pkg in rpm app/squashfs-root; do
    for exe in ruca ruca-desktop ruca-remote ruca-host ruca-session ruca-update; do
        cmp "deb/usr/lib/ruca/$exe" "$pkg/usr/lib/ruca/$exe"
    done
    for file in Geist-OFL.txt JetBrainsMono-OFL.txt SymbolsNerdFontMono-OFL.txt FONT-NOTICES.txt THIRD-PARTY-LICENSES.txt; do
        cmp "deb/usr/share/doc/ruca/$file" "$pkg/usr/share/doc/ruca/$file"
    done
    cmp deb/usr/share/applications/ruca.desktop "$pkg/usr/share/applications/ruca.desktop"
    diff -r deb/usr/share/icons "$pkg/usr/share/icons"
done
# Its folder is gone when it ends, and Ruca's terminals find `ruca` alone, by a path that lasts.
! grep -q usr/bin app/squashfs-root/AppRun || { echo 'AppRun puts the mounted programs on PATH' >&2; exit 1; }
# Run the RPM CLI and open the desktop and browser through the actual AppImage launcher.
ln -s "$stage/rpm/usr/bin/ruca" launch/ruca
cat > launch/ruca-desktop <<'LAUNCH'
#!/bin/sh
exec "$RUCA_SMOKE_APPIMAGE" --appimage-extract-and-run "$@"
LAUNCH
chmod +x launch/ruca-desktop
RUCA_SMOKE_APPIMAGE="$image" "$here/smoke-linux.sh" "$stage/launch"
