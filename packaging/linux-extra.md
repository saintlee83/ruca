# Linux RPM and AppImage

On the native amd64 or arm64 Linux builder, run the following after building the Debian package. Both artifacts use the six executables, desktop entry, icons and licenses from that package.

```sh
apt-get install curl rpm squashfs-tools
./packaging/linux-extra.sh target/dist/*.deb
```

The script writes the RPM and executable type 2 AppImage beside the input package. Pass a second argument to choose an output directory. An offline build can set `APPIMAGE_RUNTIME_FILE` to an already downloaded runtime for the host architecture. The script verifies the SHA-256 of the launcher from release `20251108` in both cases. [AppImage runtime release](https://github.com/AppImage/type2-runtime/releases/tag/20251108)

The desktop and browser preview use the host's glibc, GTK 3, WebKitGTK 4.1, X11 or Wayland, xkbcommon with X11 support, OpenGL and EGL. Install those libraries, Git and CA certificates on targets that run the AppImage. The RPM declares system dependencies, including ELF requirements generated from the actual binaries. As the Debian package does, it recommends `xdg-open`, `notify-send`, the Noto CJK fonts and the desktop portal, which package managers install unless told otherwise. On a target that runs the AppImage, install them yourself. The builder's glibc symbol versions determine the minimum runtime ABI. Normal AppImage mounting uses FUSE. A system without FUSE can launch the application with `./ruca-<version>-<arch>.AppImage --appimage-extract-and-run`.

To verify the RPM digest, compare the six ELF executables against the original Debian package, and open the AppImage desktop and a loopback browser preview on Xvfb, run the smoke test below. It also needs `cpio`, `rpm2cpio`, `xvfb`, `xauth`, `xdotool`, Python 3 and the desktop runtime libraries.

```sh
./packaging/smoke-linux-extra.sh target/dist/*.deb target/dist/*.rpm target/dist/*.AppImage
```
