//! Only the package manager may change a system installation. An AppImage
//! can update in place in its owner's private directory.
use super::*;
use std::{
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
};

/// A machine can have both dpkg and rpm installed. Match the manager
/// that actually owns the running file before offering an in-app update.
pub(super) fn owns(program: &Path, file: &str) -> bool {
    let deb = file.ends_with(".deb");
    let mut command = if deb {
        let mut query = Command::new("/usr/bin/dpkg-query");
        query.args(["--search", "--"]);
        query
    } else {
        let mut query = Command::new("/usr/bin/rpm");
        query.args(["--query", "--queryformat", "%{NAME}", "--file"]);
        query
    };
    command
        .arg(program)
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/")
        .stdin(std::process::Stdio::null());
    ruca_workspace::output_within(&mut command, std::time::Duration::from_secs(5))
        .is_ok_and(|out| out.status.success() && owned(&out.stdout, deb))
}

fn owned(bytes: &[u8], deb: bool) -> bool {
    let Ok(line) = std::str::from_utf8(bytes) else {
        return false;
    };
    let line = line.trim();
    if deb {
        let Some(package) = line.strip_suffix(": /usr/lib/ruca/ruca-desktop") else {
            return false;
        };
        matches!(package, "ruca" | "ruca:amd64" | "ruca:arm64")
    } else {
        line == "ruca"
    }
}

#[cfg(test)]
#[test]
fn a_linux_package_must_own_this_program() {
    assert!(owned(b"ruca: /usr/lib/ruca/ruca-desktop\n", true));
    assert!(owned(b"ruca:amd64: /usr/lib/ruca/ruca-desktop\n", true));
    assert!(owned(b"ruca", false));
    assert!(!owned(b"ruca-host: /usr/lib/ruca/ruca-desktop", true));
    assert!(!owned(b"ruca: /opt/ruca/ruca-desktop", true));
    assert!(!owned(b"ruca\nother", false));
}

fn appimage(path: &Path) -> io::Result<()> {
    let mut header = [0u8; 11];
    fs::File::open(path)?.read_exact(&mut header)?;
    if &header[..4] != b"\x7fELF" || &header[8..] != b"AI\x02" {
        return Err(io::Error::other("Expected a type 2 AppImage."));
    }
    Ok(())
}

fn replace(ready: &Ready, installer: &Path) -> io::Result<()> {
    let old = &ready.program;
    let parent = old.parent().ok_or_else(changed)?;
    let user = fs::metadata("/proc/self")?.uid();
    for path in [parent, old.as_path()] {
        let info = path.symlink_metadata()?;
        if path.canonicalize()? != path || info.uid() != user || info.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "Update this AppImage in a folder only you can change.",
            ));
        }
    }
    appimage(old)?;
    let folder = temporary(Some(parent), ".ruca-previous-")?;
    let next = folder.path().join(&ready.update.artifact().file);
    fs::copy(installer, &next)?;
    check_file(&ready.update, &next)?;
    appimage(&next)?;
    fs::set_permissions(&next, fs::Permissions::from_mode(0o755))?;
    if ruca_workspace::program::replaced() {
        return Err(changed());
    }
    fs::hard_link(old, folder.path().join("previous.AppImage"))?;
    let _ = folder.keep();
    fs::rename(&next, old)
}

pub(super) fn install(ready: Ready, installer: &Path) -> io::Result<Next> {
    if ready.update.artifact().file.ends_with(".AppImage") {
        replace(&ready, installer)?;
    } else {
        let args = if ready.update.artifact().file.ends_with(".deb") {
            ["/usr/bin/dpkg", "--install"]
        } else {
            ["/usr/bin/rpm", "--upgrade"]
        };
        if !Path::new(args[0]).is_file() || !Path::new("/usr/bin/pkexec").is_file() {
            return Err(io::Error::other(
                "Save the verified installer and open it with your package manager.",
            ));
        }
        checked(
            Command::new("/usr/bin/pkexec").args(args).arg(installer),
            "The system package installation",
        )?;
        if !ruca_workspace::program::replaced() {
            return Err(io::Error::other("The system did not install a newer Ruca."));
        }
    }
    Ok(Next::Restart)
}
