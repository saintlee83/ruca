#!/bin/sh
# Repackage the native Debian release as an RPM and a type 2 AppImage.
# Host tools and runtime libraries are documented in linux-extra.md.
set -eu
die() { echo "$*" >&2; exit 1; }
[ "$#" -ge 1 ] && [ "$#" -le 2 ] || die 'Usage: linux-extra.sh RELEASE.deb [OUTPUT_DIR]'
deb=$(realpath -- "$1")
out=${2:-$(dirname -- "$deb")}
mkdir -p -- "$out"
out=$(realpath -- "$out")
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
[ "$(dpkg-deb -f "$deb" Package)" = orca-rust ] || die 'Expected an orca-rust .deb'
version=$(dpkg-deb -f "$deb" Version)
case "$version" in ''|*[!0-9a-zA-Z.+-]*) die "Unsupported package version: $version";; esac
case "$(dpkg-deb -f "$deb" Architecture)/$(uname -m)" in
    arm64/aarch64)
        arch=aarch64
        digest=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444;;
    amd64/x86_64)
        arch=x86_64
        digest=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d;;
    *) die 'Expected a native arm64 or amd64 Linux .deb';;
esac
stage=$(mktemp -d "$out/.orca-linux.XXXXXXXX")
rpmroot=
trap 'rm -rf "$stage" "$rpmroot"' EXIT
app="$stage/AppDir"
dpkg-deb -x "$deb" "$app"
# rpmbuild expands its private build directory as spec syntax, including whitespace.
rpmroot=$(mktemp -d /tmp/orca-rpm.XXXXXXXX)
mkdir -p "$rpmroot/SOURCES"
tar -cf "$rpmroot/SOURCES/payload.tar" -C "$app" usr
rpmversion=$(printf '%s' "$version" | sed 's/-/~/')
cat > "$stage/orca.spec" <<SPEC
Name: orca-rust
Version: $rpmversion
Release: 1
Summary: Orca Rust workspace IDE and command-line tools
License: MIT AND OFL-1.1
Source0: payload.tar
BuildArch: $arch
Requires: git, ca-certificates
Requires: libgtk-3.so.0()(64bit), libwebkit2gtk-4.1.so.0()(64bit)
Requires: libxkbcommon.so.0()(64bit), libxkbcommon-x11.so.0()(64bit)
Requires: libGL.so.1()(64bit), libEGL.so.1()(64bit), libX11.so.6()(64bit), libwayland-client.so.0()(64bit)
%global debug_package %{nil}
%global __os_install_post %{nil}

%description
Native workspace IDE, CLI, sessions, remote host and updater for Orca Rust.

%install
mkdir -p "%{buildroot}"
tar -xf "%{SOURCE0}" -C "%{buildroot}"

%files
/usr/lib/orca-rust
/usr/bin/orca-rust
/usr/bin/orca-desktop
/usr/bin/orca-remote
/usr/bin/orca-host
/usr/bin/orca-session
/usr/bin/orca-update
/usr/share/applications/orca-rust.desktop
/usr/share/icons/hicolor/256x256/apps/orca-rust.png
/usr/share/doc/orca-rust
SPEC
rpmbuild -bb --define "_topdir $rpmroot" "$stage/orca.spec"
rpmfile="orca-rust-$rpmversion-1.$arch.rpm"

runtime="$stage/runtime"
if [ -n "${APPIMAGE_RUNTIME_FILE:-}" ]; then
    cp -- "$APPIMAGE_RUNTIME_FILE" "$runtime"
else
    curl --fail --location --silent --show-error --retry 3 \
        "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$arch" -o "$runtime"
fi
(cd "$stage" && printf '%s  runtime\n' "$digest" | sha256sum -c -)
install -m 644 "$here/AppImage-runtime-LICENSE.txt" "$app/usr/share/doc/orca-rust/"
ln -s usr/share/applications/orca-rust.desktop "$app/orca-rust.desktop"
ln -s usr/share/icons/hicolor/256x256/apps/orca-rust.png "$app/orca-rust.png"
ln -s orca-rust.png "$app/.DirIcon"
cat > "$app/AppRun" <<'LAUNCH'
#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
export PATH="$root/usr/bin:$PATH"
exec "$root/usr/lib/orca-rust/orca-desktop" "$@"
LAUNCH
chmod 755 "$app/AppRun"
mksquashfs "$app" "$stage/payload.sqfs" -comp zstd -noappend -all-root -no-xattrs -no-progress
image="orca-rust-$version-$arch.AppImage"
cat "$runtime" "$stage/payload.sqfs" > "$stage/$image"
chmod 755 "$stage/$image"
[ "$("$stage/$image" --appimage-offset)" = "$(stat -c %s "$runtime")" ] || die 'AppImage runtime offset mismatch'
mv -- "$rpmroot/RPMS/$arch/$rpmfile" "$stage/$rpmfile"
mv -f -- "$stage/$rpmfile" "$out/$rpmfile"
mv -f -- "$stage/$image" "$out/$image"
printf '%s\n' "$out/$rpmfile" "$out/$image"
