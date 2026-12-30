//! Installation is offered only for the publisher fixed in this build. A
//! runtime feed, including a local test manifest, can still be saved by hand.
use super::{Download, Publisher, Update};
#[cfg(any(test, unix))]
use std::fs;
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
use tempfile::TempDir;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod windows;

pub(super) enum Next {
    #[cfg_attr(windows, allow(dead_code))]
    Restart,
    #[cfg(windows)]
    InstallerRestarts,
}

pub(super) struct Ready {
    update: Arc<Update>,
    directory: TempDir,
    program: PathBuf,
}

/// Match Ruca's own installation layouts. An installer for one layout
/// must not create a second installation alongside the one being updated.
fn compatible(platform: &str, program: &Path, file: &str) -> bool {
    match platform {
        "macos" => {
            program.ends_with("ruca.app/Contents/MacOS/ruca-desktop")
                && (file.ends_with(".dmg")
                    || file.ends_with(".zip")
                    || file.ends_with(".pkg")
                        && program
                            == Path::new("/Applications/ruca.app/Contents/MacOS/ruca-desktop"))
        }
        "linux" => {
            program == Path::new("/usr/lib/ruca/ruca-desktop")
                && (file.ends_with(".deb") || file.ends_with(".rpm"))
                || program.extension().is_some_and(|s| s == "AppImage")
                    && file.ends_with(".AppImage")
        }
        "windows" => {
            program.ends_with("ruca (NSIS)/ruca-desktop.exe")
                && file.ends_with("-windows-x64-setup.exe")
                || program.ends_with("ruca/ruca-desktop.exe") && file.ends_with("-windows-x64.msi")
        }
        _ => false,
    }
}

pub(super) fn supported(update: &Update) -> bool {
    Publisher::built_in().is_some()
        && update.signed_by_builder()
        && update.available()
        && ruca_workspace::program::installed().is_ok_and(|program| {
            let file = &update.artifact().file;
            if !compatible(std::env::consts::OS, &program, file) {
                return false;
            }
            #[cfg(windows)]
            {
                if file.ends_with(".msi") {
                    ruca_update::msi::supported(update, &program)
                } else {
                    ruca_update::msi::nsis_installation(&program)
                }
            }
            #[cfg(target_os = "linux")]
            {
                file.ends_with(".AppImage")
                    || (ruca_update::linux::supported(file) && linux::owns(&program, file))
            }
            #[cfg(not(any(target_os = "linux", windows)))]
            {
                true
            }
        })
}

fn temporary(parent: Option<&Path>, prefix: &str) -> io::Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    match parent {
        Some(p) => builder.tempdir_in(p),
        None => builder.tempdir(),
    }
}

/// Verify again after the review, before handing a file to an OS installer.
fn check_file(update: &Update, path: &Path) -> io::Result<()> {
    if !path.symlink_metadata()?.file_type().is_file() {
        return Err(io::Error::other(
            "The installer is no longer a regular file.",
        ));
    }
    let now = ruca_update::describe(path).map_err(io::Error::other)?;
    let signed = update.artifact();
    if now.file != signed.file
        || now.size != signed.size
        || !now.sha256.eq_ignore_ascii_case(&signed.sha256)
    {
        return Err(io::Error::other(
            "The verified installer changed. Download it again.",
        ));
    }
    Ok(())
}

pub(super) fn stage(update: Arc<Update>, download: &Download) -> io::Result<Ready> {
    if !supported(&update) {
        return Err(io::Error::other(
            "Save this installer and open it yourself.",
        ));
    }
    let program = ruca_workspace::program::installed()?;
    let directory = temporary(None, "ruca-update-")?;
    update
        .download(directory.path(), download)
        .map_err(io::Error::other)?;
    Ok(Ready {
        update,
        directory,
        program,
    })
}

impl Ready {
    pub(super) fn version(&self) -> &ruca_update::Version {
        self.update.version()
    }
    pub(super) fn explain(&self) -> String {
        let file = &self.update.artifact().file;
        let target = self.program.display();
        if file.ends_with(".pkg") {
            let target = self
                .program
                .ancestors()
                .nth(3)
                .unwrap_or(&self.program)
                .display();
            return format!(
                "Verified package {file}\n\nRuca will replace only the app bundle at {target} with your current permissions and restart. Package scripts are never run and the system installer receipt stays unchanged. For a full system installation, save the verified installer instead."
            );
        }
        if file.ends_with(".msi") {
            return format!(
                "Verified installer {file}\n\nWindows Installer will update {target} for this user only. Close running Ruca sessions first. A signed Windows PowerShell process will wait for Ruca to exit, verify the file again and reopen Ruca after Windows confirms the update."
            );
        }
        format!(
            "Verified installer: {file}\n\nThis updates {target}. Your system may ask for permission. Save your work first. Ruca restarts after the installation."
        )
    }

    pub(super) fn install(self) -> io::Result<Next> {
        let path = self.directory.path().join(&self.update.artifact().file);
        if !supported(&self.update)
            || ruca_workspace::program::installed()? != self.program
            || ruca_workspace::program::replaced()
        {
            return Err(changed());
        }
        check_file(&self.update, &path)?;
        #[cfg(target_os = "macos")]
        return mac::install(self, &path);
        #[cfg(target_os = "linux")]
        return linux::install(self, &path);
        #[cfg(windows)]
        return windows::install(self, &path);
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Use a native installer.",
        ))
    }
}

fn changed() -> io::Error {
    io::Error::other("Ruca changed while the update was waiting. Restart and check again.")
}

#[cfg(target_os = "macos")]
fn checked(command: &mut Command, what: &str) -> io::Result<()> {
    use std::process::Stdio;
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{what} failed or was cancelled. Ruca stayed open."
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn do_not_start_an_installer_for_a_different_layout() {
        let mac = Path::new("/Applications/ruca.app/Contents/MacOS/ruca-desktop");
        assert!(compatible("macos", mac, "ruca-1-arm64.dmg"));
        assert!(!compatible("macos", mac, "ruca-1.exe"));
        assert!(compatible("macos", mac, "ruca-1.pkg"));
        assert!(!compatible(
            "macos",
            Path::new("/Applications/Other/ruca.app/Contents/MacOS/ruca-desktop"),
            "ruca-1.pkg"
        ));
        assert!(!compatible(
            "macos",
            Path::new("target/release/ruca-desktop"),
            "ruca-1.dmg"
        ));
        let appimage = Path::new("/apps/ruca-1.AppImage");
        assert!(compatible("linux", appimage, "ruca-2.AppImage"));
        assert!(!compatible("linux", appimage, "ruca-2.deb"));
        assert!(compatible(
            "linux",
            Path::new("/usr/lib/ruca/ruca-desktop"),
            "ruca-2.deb"
        ));
        let win = Path::new("Programs/ruca (NSIS)/ruca-desktop.exe");
        assert!(compatible("windows", win, "ruca-1-windows-x64-setup.exe"));
        assert!(!compatible("windows", win, "ruca-1.exe"));
        let msi = Path::new("Programs/ruca/ruca-desktop.exe");
        assert!(compatible("windows", msi, "ruca-1-windows-x64.msi"));
        assert!(!compatible("windows", msi, "ruca-1-windows-x64-setup.exe"));
        assert!(!compatible("windows", win, "ruca-1-windows-x64.msi"));
    }
    #[test]
    fn the_installer_is_checked_after_download_and_before_use() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let update = crate::updates::tests::offered(folder.path())?;
        assert!(!update.signed_by_builder());
        let installer = folder.path().join("ruca-test.zip");
        check_file(&update, &installer)?;
        fs::write(&installer, "different")?;
        assert!(check_file(&update, &installer).is_err());
        let stage = stage(Arc::new(update), &Download::default());
        assert!(
            stage.is_err(),
            "a runtime key cannot authorize installation"
        );
        Ok(())
    }
    #[cfg(unix)]
    #[test]
    fn a_link_to_a_verified_installer_is_refused() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let update = crate::updates::tests::offered(folder.path())?;
        let other = temporary(None, "test-update-")?;
        let installed = other.path().join("ruca-test.zip");
        std::os::unix::fs::symlink(folder.path().join("ruca-test.zip"), &installed)?;
        assert!(check_file(&update, &installed).is_err());
        Ok(())
    }
}
