//! The new bundle is staged beside the running app. The atomic swap leaves
//! the previous bundle in a private folder for manual recovery.
use super::*;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

fn field(plist: &Path, name: &str) -> io::Result<String> {
    let found = Command::new("/usr/bin/plutil")
        .args(["-extract", name, "raw", "-o", "-", "--"])
        .arg(plist)
        .output()?;
    if !found.status.success() {
        return Err(io::Error::other(
            "The installer has no valid Ruca version information.",
        ));
    }
    Ok(String::from_utf8_lossy(&found.stdout).trim().to_owned())
}

fn bundle(path: &Path, version: &str) -> io::Result<()> {
    let exe = path.join("Contents/MacOS/ruca-desktop");
    let plist = path.join("Contents/Info.plist");
    if path.canonicalize()? != path
        || exe.canonicalize()? != exe
        || !exe.is_file()
        || plist.canonicalize()? != plist
        || !plist.is_file()
        || field(&plist, "CFBundleIdentifier")? != "app.ruca.desktop"
        || field(&plist, "CFBundleShortVersionString")? != version
    {
        return Err(io::Error::other(
            "This installer does not contain the expected version of Ruca.",
        ));
    }
    checked(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(path),
        "The macOS signature check",
    )
}

/// Mount read-only and copy only Ruca. Never let a failed detach cause
/// recursive cleanup to visit the mounted filesystem.
fn image(installer: &Path, destination: &Path) -> io::Result<()> {
    let folder = temporary(None, "ruca-image-")?;
    let mount = folder.path().join("image");
    fs::create_dir(&mount)?;
    checked(
        Command::new("/usr/bin/hdiutil")
            .args([
                "attach",
                "-readonly",
                "-nobrowse",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(&mount)
            .arg(installer),
        "Opening the disk image",
    )?;
    let from = mount.join("ruca.app");
    let copy = if from.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        checked(
            Command::new("/usr/bin/ditto").arg(&from).arg(destination),
            "Copying Ruca",
        )
    } else {
        Err(io::Error::other(
            "The disk image does not contain ruca.app.",
        ))
    };
    if let Err(e) = checked(
        Command::new("/usr/bin/hdiutil").arg("detach").arg(&mount),
        "Ejecting the disk image",
    ) {
        let _ = folder.keep();
        return Err(e);
    }
    copy
}

fn swap(new: &Path, old: &Path) -> io::Result<()> {
    let name = |path: &Path| CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other);
    let (new, old) = (name(new)?, name(old)?);
    // SAFETY: both NUL-terminated names live through this call. RENAME_SWAP
    // either exchanges the two existing entries or changes neither of them.
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            new.as_ptr(),
            libc::AT_FDCWD,
            old.as_ptr(),
            libc::RENAME_SWAP,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Both ends of the pipe must finish. Cancel the other end on an error,
/// including an extractor that stopped before reading the whole payload.
fn wait_for_tools(tools: &mut [std::process::Child], limit: std::time::Duration) -> io::Result<()> {
    let deadline = std::time::Instant::now() + limit;
    let result = (|| loop {
        let mut finished = true;
        for child in tools.iter_mut() {
            match child.try_wait()? {
                Some(status) if !status.success() => {
                    return Err(io::Error::other(
                        "Could not read this package. Save the verified installer instead.",
                    ));
                }
                None => finished = false,
                _ => {}
            }
        }
        if finished {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Reading the package took too long.",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    })();
    if result.is_err() {
        for child in tools {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    result
}

fn access_error(e: io::Error) -> io::Error {
    if e.kind() == io::ErrorKind::PermissionDenied {
        io::Error::new(
            e.kind(),
            "Ruca cannot replace this app with your current permissions. Save the verified installer instead.",
        )
    } else {
        e
    }
}

/// The single-component package produced by packaging/package.sh contains a
/// gzip-compressed cpio payload in a xar archive. Extract just the bundle, as
/// the current user. No installer or package scripts run with elevated rights.
fn package(mut snapshot: fs::File, prepared: &Path) -> io::Result<()> {
    use std::io::{Read, Seek};
    use std::process::Stdio;
    let tar = || {
        let mut command = Command::new("/usr/bin/tar");
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stderr(Stdio::null());
        command
    };
    let unsupported = || {
        io::Error::other(
            "This package cannot be installed in place. Save the verified installer instead.",
        )
    };
    // A distribution package or a package with scripts needs the full system
    // installer. Never silently apply only part of such an update.
    let mut listing = tempfile::tempfile()?;
    let list = tar()
        .args(["-tf", "-"])
        .stdin(snapshot.try_clone()?)
        .stdout(listing.try_clone()?)
        .spawn()?;
    wait_for_tools(&mut [list], std::time::Duration::from_secs(120))?;
    listing.rewind()?;
    let mut contents = String::new();
    listing.take(4096).read_to_string(&mut contents)?;
    let mut names: Vec<_> = contents.lines().collect();
    names.sort_unstable();
    if names != ["Bom", "PackageInfo", "Payload"] {
        return Err(unsupported());
    }
    snapshot.rewind()?;
    let extraction = temporary(prepared.parent(), ".ruca-payload-")?;
    let mut reader = tar()
        .args(["-xOf", "-", "Payload"])
        .stdin(snapshot)
        .stdout(Stdio::piped())
        .spawn()?;
    let result = tar()
        .args(["-xf", "-", "--no-same-owner", "-C"])
        .arg(extraction.path())
        .arg("Applications/ruca.app")
        .stdin(reader.stdout.take().expect("piped package payload"))
        .stdout(Stdio::null())
        .spawn();
    let extractor = result.inspect_err(|_| {
        let _ = reader.kill();
        let _ = reader.wait();
    })?;
    wait_for_tools(
        &mut [reader, extractor],
        std::time::Duration::from_secs(300),
    )?;
    let app = extraction.path().join("Applications/ruca.app");
    if !app.symlink_metadata()?.is_dir() || app.canonicalize()? != app {
        return Err(unsupported());
    }
    fs::rename(app, prepared)
}

pub(super) fn install(ready: Ready, installer: &Path) -> io::Result<Next> {
    let app = ready.program.ancestors().nth(3).ok_or_else(changed)?;
    let parent = app.parent().ok_or_else(changed)?;
    let folder = temporary(Some(parent), ".ruca-previous-").map_err(access_error)?;
    let prepared = folder.path().join("ruca.app");
    let file = &ready.update.artifact().file;
    if file.ends_with(".pkg") {
        if app != Path::new("/Applications/ruca.app") {
            return Err(changed());
        }
        let snapshot = ready
            .update
            .verified_snapshot(installer)
            .map_err(io::Error::other)?;
        package(snapshot, &prepared)?;
    } else if file.ends_with(".dmg") {
        image(installer, &prepared)?;
    } else {
        checked(
            Command::new("/usr/bin/ditto")
                .args(["-x", "-k"])
                .arg(installer)
                .arg(folder.path()),
            "Opening the signed archive",
        )?;
    }
    bundle(&prepared, &ready.version().to_string())?;
    if ruca_workspace::program::replaced() || app.canonicalize()? != app {
        return Err(changed());
    }
    // From here on the folder can hold the user's previous bundle.
    // Never run a temporary directory's cleanup on it, even on a panic.
    let _ = folder.keep();
    swap(&prepared, app).map_err(access_error)?;
    Ok(Next::Restart)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(root: &Path, scripts: bool) -> io::Result<PathBuf> {
        let contents = root.join("payload/Applications/ruca.app/Contents");
        fs::create_dir_all(&contents)?;
        fs::write(contents.join("note"), "reviewed bytes")?;
        let output = root.join("ruca-sample.pkg");
        let mut build = Command::new("/usr/bin/pkgbuild");
        build.arg("--root").arg(root.join("payload")).args([
            "--identifier",
            "app.ruca.desktop.pkg",
            "--version",
            "99.0.0",
            "--install-location",
            "/",
        ]);
        if scripts {
            let folder = root.join("scripts");
            fs::create_dir(&folder)?;
            fs::write(folder.join("resource.txt"), "not part of the app")?;
            build.arg("--scripts").arg(folder);
        }
        checked(build.arg(&output), "Preparing a synthetic package")?;
        Ok(output)
    }

    #[test]
    fn the_extractor_only_sees_the_verified_snapshot() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let original = fixture(&root, false)?;
        let update = crate::updates::tests::offer_file(&root, &original)?;
        let pinned = update
            .verified_snapshot(&original)
            .map_err(io::Error::other)?;
        use std::os::unix::fs::MetadataExt;
        assert_eq!(pinned.metadata()?.nlink(), 0);
        let moved = root.join("previous.pkg");
        fs::rename(&original, &moved)?;
        fs::write(&original, "different package")?;
        fs::write(&moved, "contents changed")?;
        assert!(update.verified_snapshot(&original).is_err());
        let prepared = root.join("ruca.app");
        package(pinned, &prepared)?;
        assert_eq!(fs::read(prepared.join("Contents/note"))?, b"reviewed bytes");
        // A synthetic folder has no valid application signature or plist.
        assert!(bundle(&prepared, "99.0.0").is_err());
        Ok(())
    }

    #[test]
    fn a_package_with_scripts_is_left_for_manual_installation() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let path = fixture(&root, true)?;
        let update = crate::updates::tests::offer_file(&root, &path)?;
        let pinned = update.verified_snapshot(&path).map_err(io::Error::other)?;
        let prepared = root.join("ruca.app");
        assert!(package(pinned, &prepared).is_err());
        assert!(!prepared.exists());
        Ok(())
    }

    #[test]
    fn a_stalled_package_reader_is_reaped() -> io::Result<()> {
        let mut children = [Command::new("/bin/sleep").arg("30").spawn()?];
        let error = wait_for_tools(&mut children, std::time::Duration::ZERO).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(children[0].try_wait()?.is_some());
        assert!(
            access_error(io::ErrorKind::PermissionDenied.into())
                .to_string()
                .contains("Save the verified installer")
        );
        Ok(())
    }

    #[test]
    fn a_bundle_swap_keeps_both_versions_and_does_nothing_when_one_is_missing() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (first, second) = (root.path().join("first"), root.path().join("second"));
        fs::create_dir(&first)?;
        fs::write(first.join("note"), "old")?;
        assert!(swap(&first, &second).is_err());
        assert_eq!(fs::read(first.join("note"))?, b"old");
        fs::create_dir(&second)?;
        fs::write(second.join("note"), "new")?;
        swap(&first, &second)?;
        assert_eq!(fs::read(first.join("note"))?, b"new");
        assert_eq!(fs::read(second.join("note"))?, b"old");
        Ok(())
    }
}
