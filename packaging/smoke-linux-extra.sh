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
    for exe in orca orca-desktop orca-remote orca-host orca-session orca-update; do
        cmp "deb/usr/lib/orca-rust/$exe" "$pkg/usr/lib/orca-rust/$exe"
    done
    cmp deb/usr/share/applications/orca-rust.desktop "$pkg/usr/share/applications/orca-rust.desktop"
    cmp deb/usr/share/icons/hicolor/256x256/apps/orca-rust.png "$pkg/usr/share/icons/hicolor/256x256/apps/orca-rust.png"
done
# Run the RPM CLI and open the desktop and browser through the actual AppImage launcher.
ln -s "$stage/rpm/usr/bin/orca-rust" launch/orca
cat > launch/orca-desktop <<'LAUNCH'
#!/bin/sh
exec "$ORCA_SMOKE_APPIMAGE" --appimage-extract-and-run "$@"
LAUNCH
chmod +x launch/orca-desktop
ORCA_SMOKE_APPIMAGE="$image" "$here/smoke-linux.sh" "$stage/launch"
