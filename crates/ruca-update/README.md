# Signed desktop releases

`ruca-update` verifies an Ed25519 signature on the release manifest, selects the current OS and CPU, and verifies the installer's SHA-256 and byte count before making the file visible. The target directory must already exist. The download command preserves existing files and the installed application. The desktop can also stage a verified package when the owner enables automatic downloads and the running build has a built-in publisher. Installation requires a separate review and confirmation. For the platform requirements, see [Installers and updates](../../docs/usage.md#installers-and-updates).

On macOS the desktop can replace the app from a DMG, ZIP or the standard single-component Ruca PKG. For a PKG the desktop checks the bytes while copying to an anonymous file and extracts the app from that file under the current user. It checks the bundle identifier, version and code signature before swapping. Package scripts and installer receipts require a separate manual installation.

For DEB and RPM installations the desktop calls the installed `/usr/lib/ruca/ruca-update` through [pkexec](https://polkit.pages.freedesktop.org/polkit/pkexec.1.html) with the session's graphical authentication agent. The helper receives the signed release and installer bytes over standard input. It verifies the release against its own built-in publisher and stages the matching package under `/var/lib` in a private directory owned by root. The directory lasts until the package manager exits. Manual downloads and AppImage updates do not require polkit.

The desktop offers **Software updates** when it knows a source, which it has from one of two places:

- A build made with `RUCA_BUILD_UPDATE_FEED` (an HTTPS URL) and `RUCA_BUILD_UPDATE_KEY` (the public key itself) looks there and nowhere else. It ignores the variables below. Otherwise a project, a login script or another program that sets a variable could decide whose installer Ruca offers as verified. [Releases](../../docs/releasing.md)
- For any other build, the administrator sets both `RUCA_UPDATE_FEED` (an HTTPS URL or local manifest path) and `RUCA_UPDATE_PUBLIC_KEY` (a trusted local public-key file). Existing `ORCA_UPDATE_FEED` and `ORCA_UPDATE_PUBLIC_KEY` settings and signed `orca-rust` installer names are also supported.

`ruca-update check` and `ruca-update download` use the same source when you pass neither option. With `--feed` and `--public-key` you choose another one for that command. `ruca-update runtime` never uses the source of the build, which names desktop installers.

A server may redirect up to five times, and only to HTTPS. A manifest has to arrive within 60 seconds. An installer may take as long as it needs, but the download ends when the server sends nothing for 60 seconds. If it fails, or you cancel it with **Cancel download**, Ctrl+C or by quitting Ruca, what has arrived is removed. Only if the program is killed does a hidden `.ruca-download-` file stay in the directory. Installers can be `.pkg`, `.dmg`, `.zip`, `.deb`, `.rpm`, `.AppImage`, `.msi` or `.exe` files, one for each system. Make a downloaded AppImage executable before you open it.

```sh
ruca-update check --feed /path/to/releases.json --public-key /trusted/publisher.pub
ruca-update download --feed /path/to/releases.json --public-key /trusted/publisher.pub --directory /path/to/downloads
```

To prepare a release offline, use a private directory for the signing key. Distribute its public key to clients independently of the feed. The signed manifest and the named installers must be served from the same directory. The native package's platform code signature is a separate publishing step.

```sh
ruca-update keygen --private-key publisher.der --public-key publisher.pub
ruca-update sign --release 0.2.0 --private-key publisher.der --output releases.json \
    --artifact macos-aarch64=/path/to/ruca-0.2.0-arm64.pkg \
    --artifact linux-aarch64=/path/to/ruca_0.2.0_arm64.deb
```

The public key is standard base64 of the 32 Ed25519 public bytes. The signed bytes are exactly the base64-decoded `payload` in the JSON envelope. Each artifact is capped at 2 GiB. Downgrades and unsigned manifests are rejected. No release URL and no publisher key is set in this repository.

## Managed backend runtime

`ruca-update runtime` installs the ten executables and license from the native ruca backend bundle into an owner-only local directory. Its parent must exist. On Windows use a directory inside the current user's private profile. On macOS and Linux use an owner-controlled parent. The publisher signs the existing `ruca-backend-<version>-<platform>.tar.gz` or Windows `.zip` produced by `packaging/headless.py --backend`. Provide the public key independently. The package version, archive name, platform, signature, byte count, checksum and exact member list are checked before selection.

```sh
ruca-update sign --release 0.1.0 --private-key publisher.der --output /releases/backend.json \
  --artifact linux-aarch64=/releases/ruca-backend-0.1.0-linux-arm64.tar.gz
ruca-update runtime --root "$RUNTIME_ROOT" install --feed /releases/backend.json --public-key publisher.pub
ruca-update runtime --root "$RUNTIME_ROOT" status
ruca-update runtime --root "$RUNTIME_ROOT" path ruca-host
ruca-update runtime --root "$RUNTIME_ROOT" update --feed /releases/newer.json --public-key publisher.pub
ruca-update runtime --root "$RUNTIME_ROOT" rollback
ruca-update runtime --root "$RUNTIME_ROOT" recover --feed /releases/backend.json --public-key publisher.pub
```

Place the signed manifest beside its named archives. Each update stages a separate directory and atomically publishes the selected version while holding a local process lock. `path` verifies the installed files and returns the absolute executable path for the operator to invoke. `status` reports the selected and previous versions, the highest admitted release and whether the active files match their receipt. The first install pins the publisher. A later update must advance beyond the selected version and respect the highest admitted release. Following rollback, the identical previously admitted highest release may be selected again through its signed feed.

`rollback` verifies the preceding installation before selecting it. A repeated rollback keeps the same selection. `recover` rechecks the original publisher and archive digest, and restages damaged active files in a new directory. Older directories remain available to processes already using them. A crash before publication can leave an unselected directory under `versions`. The selected state stays in `runtime.json`; keep the signed feed available for repair.

The operator controls when running services restart. Managed agent provider installation, remote process supervision, recipe VM provisioning and wake operations require separate workflows.
