# Releasing Ruca

[Build guide](../BUILD.md) · [Update feed](../crates/ruca-update/README.md)

The workflow [Release](../.github/workflows/release.yml) builds and tests the desktop packages as every push to `main` does, and puts them in a **draft** release with their checksums and a list of the changes. It publishes nothing and creates no tag. What only the owner of Ruca can do is marked below.

**Not tried yet:** the workflow has never run. Signing and notarization were only tried with programs that stand in for Apple's. Leave time for corrections at the first release.

## Each release

1. Set the next `version` under `[workspace.package]` in [Cargo.toml](../Cargo.toml), as three numbers such as `0.2.0`. Run `cargo update --workspace` so that `Cargo.lock` follows, and merge both to `main`. All desktop packages, the command-line tools and the check for updates take it from there.
2. Under **Actions**, start **Release** on `main`. The workflow stops if the version is not three numbers or is released already.
3. Download the files of the draft and check them with `shasum -a 256 -c SHA256SUMS`. Install and try them. CI tests the packages on macOS 15, Ubuntu 24.04 and Windows Server only.
4. **Owner:** if Ruca has an update source, sign the list of installers on your own computer and add `releases.json` to the draft. Name one file for each system.

   ```sh
   ruca-update sign --release 0.2.0 --private-key publisher.der --output releases.json \
       --artifact macos-aarch64=ruca-0.2.0-arm64.dmg \
       --artifact macos-x86_64=ruca-0.2.0-x86_64.dmg \
       --artifact linux-aarch64=ruca_0.2.0_arm64.deb \
       --artifact linux-x86_64=ruca_0.2.0_amd64.deb \
       --artifact windows-x86_64=ruca-0.2.0-windows-x64-setup.exe
   ```

   Ruca offers this one file to everyone on that system, so on Linux someone with an RPM or an AppImage is offered the DEB too.
5. **Owner:** publish the draft. Only now does the tag exist, and only now can Ruca find the release.

To try again, delete the draft and start the workflow once more.

## What the owner has to decide and set up

Everything here is empty today. Until it is set, the packages for macOS have an ad hoc signature and no package looks for updates, as before.

### Where Ruca looks for updates

Decide where releases live. Everyone has to be able to download them without signing in. Then create the key for the list of installers, once, on your own computer:

```sh
ruca-update keygen --private-key publisher.der --public-key publisher.pub
```

Keep `publisher.der` offline and make a copy of it. GitHub does not need it. Whoever has it can offer any program as a new version of Ruca, and without it the installed versions can get no more updates. In the repository settings, add the variables:

| Variable | Value |
| --- | --- |
| `RUCA_UPDATE_FEED` | The `https://` address of `releases.json`. For releases on GitHub: `https://github.com/<owner>/<repository>/releases/latest/download/releases.json` |
| `RUCA_UPDATE_PUBLIC_KEY` | The text in `publisher.pub` |

Both become part of the packages, so they apply from the next release on. The build stops if only one is set, if the address is not `https://` or has a `?` or `#`, or if the key is a file name. Whether Ruca looks for updates without being asked is a separate decision: today it looks only when you open **Software updates**.

To build such a package yourself, set the same values as `RUCA_BUILD_UPDATE_FEED` and `RUCA_BUILD_UPDATE_KEY`.

### Signing for macOS

macOS warns about a downloaded app that Apple does not know. Signing needs a membership in the Apple Developer Program and:

- The certificates **Developer ID Application** and **Developer ID Installer**. Export both with their private keys and their chains into one `.p12` file. Its password may have letters, digits, `.`, `_` and `-` only.
- A team key for the App Store Connect API with the role Developer, which is a `.p8` file.

In the repository settings, create the environment `release`. Allow it for the branch `main` only, and require your approval. Add these secrets to the environment, not to the repository, so that no other workflow can read them:

| Secret | Value |
| --- | --- |
| `MACOS_CERTIFICATES` | The `.p12` file in base64: `base64 -i certificates.p12` |
| `MACOS_CERTIFICATES_PASSWORD` | Its password |
| `NOTARY_KEY` | The text of the `.p8` file |

Then add these variables to the repository:

| Variable | Value |
| --- | --- |
| `RUCA_SIGN_IDENTITY` | `Developer ID Application: <name> (<team>)` |
| `RUCA_INSTALLER_IDENTITY` | `Developer ID Installer: <name> (<team>)` |
| `RUCA_NOTARY_KEY_ID` | The ID of the API key |
| `RUCA_NOTARY_ISSUER` | The issuer ID shown above the list of API keys |

A separate job then signs the programs that the build made, sends them to Apple and packages them again. It is the only one that sees the secrets, and it runs none of the code of the project's dependencies before they are removed.

On a Mac that has the certificates in its keychain, `packaging/package.sh` does the same with these four values and `RUCA_NOTARY_KEY`, the path of the `.p8` file, as environment variables.

### Not covered

- Windows packages have no Authenticode signature, so SmartScreen warns about them.
- There is no package repository for `apt` or `dnf`, and no listing in Homebrew or a store.
- The backend bundle has [a workflow](../.github/workflows/backend.yml) of its own, and the phone apps have their own versions.

## What the packages need

- **macOS 11** or later. Ruca asks before it uses anything newer than that, and `package.sh` builds for the version in [Info.plist](../packaging/Info.plist). CI runs macOS 15 only, so try an older one before you promise it, or raise `LSMinimumSystemVersion`.
- The Linux packages recommend `xdg-utils`, `notify-send`, a font with Korean, Chinese and Japanese, and the desktop portal. They install without them. [Linux packages](../packaging/linux-extra.md)
- Every package has the licenses of the software in it as `THIRD-PARTY-LICENSES.txt`, and the archives of command-line tools have them in `LICENSE`. [licenses.py](../packaging/licenses.py) makes that text from `Cargo.lock` each time, and the build stops if a crate has none. Then add the text of its project to `packaging/licenses/<repository>.txt`.
