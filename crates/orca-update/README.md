# Signed desktop releases

`ruca-update` verifies an Ed25519 signature on the release manifest, selects the current OS and CPU, and verifies the installer's SHA-256 and byte count before making the file visible. The target directory must already exist. Existing files and the installed application are preserved. The desktop offers **Software updates** when the administrator sets both `RUCA_UPDATE_FEED` (an HTTPS URL or local manifest path) and `RUCA_UPDATE_PUBLIC_KEY` (a trusted local public-key file). Existing `ORCA_UPDATE_FEED` and `ORCA_UPDATE_PUBLIC_KEY` settings and signed `orca-rust` installer names are also supported. Only the user's download action stores an installer.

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

The public key is standard base64 of the 32 Ed25519 public bytes. The signed bytes are exactly the base64-decoded `payload` in the JSON envelope. Each artifact is capped at 2 GiB. Downgrades and unsigned manifests are rejected. The fork does not ship a release URL or a privately controlled publisher key.
