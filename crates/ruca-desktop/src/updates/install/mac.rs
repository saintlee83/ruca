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

pub(super) fn install(ready: Ready, installer: &Path) -> io::Result<Next> {
    let app = ready.program.ancestors().nth(3).ok_or_else(changed)?;
    let version = ready.version().to_string();
    if ready.update.artifact().file.ends_with(".pkg") {
        if app != Path::new("/Applications/ruca.app") {
            return Err(changed());
        }
        checked(
            Command::new("/usr/bin/open")
                .args([
                    "-W",
                    "-n",
                    "-a",
                    "/System/Library/CoreServices/Installer.app",
                ])
                .arg(installer),
            "Installing Ruca",
        )?;
        bundle(app, &version)?;
    } else {
        let parent = app.parent().ok_or_else(changed)?;
        let folder = temporary(Some(parent), ".ruca-previous-")?;
        let prepared = folder.path().join("ruca.app");
        if ready.update.artifact().file.ends_with(".dmg") {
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
        bundle(&prepared, &version)?;
        if ruca_workspace::program::replaced() || app.canonicalize()? != app {
            return Err(changed());
        }
        // From here on the folder can hold the user's previous bundle.
        // Never run a temporary directory's cleanup on it, even on a panic.
        let _ = folder.keep();
        swap(&prepared, app)?;
    }
    Ok(Next::Restart)
}

#[cfg(test)]
mod tests {
    use super::*;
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
