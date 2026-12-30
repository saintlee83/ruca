//! System package updates use the updater already installed by the package
//! manager. Only the signed manifest and package bytes cross the polkit
//! boundary. The installer receives a path created by the elevated helper.
use super::*;
use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    process::{Command, Stdio},
};
use tempfile::TempDir;

const HELPER: &str = "/usr/lib/ruca/ruca-update";
const PKEXEC: &str = "/usr/bin/pkexec";
const STAGING: &str = "/var/lib";

fn manager(file: &str) -> Option<(&'static str, &'static str)> {
    if file.ends_with(".deb") {
        Some(("/usr/bin/dpkg", "--install"))
    } else if file.ends_with(".rpm") {
        Some(("/usr/bin/rpm", "--upgrade"))
    } else {
        None
    }
}

fn system_path(path: &Path) -> bool {
    path.is_absolute()
        && path.ancestors().all(|component| {
            component
                .symlink_metadata()
                .is_ok_and(|meta| !meta.is_symlink() && meta.uid() == 0 && meta.mode() & 0o022 == 0)
        })
}

fn installed(tool: &str) -> bool {
    let path = Path::new(tool);
    system_path(path)
        && path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
}

/// The manual download option remains available on other layouts.
pub fn supported(file: &str) -> bool {
    manager(file).is_some_and(|(tool, _)| installed(tool))
        && installed(HELPER)
        && installed(PKEXEC)
        && system_path(Path::new(STAGING))
        && Path::new(STAGING).is_dir()
}

fn send(mut input: impl Read, mut output: impl Write, update: &Update) -> Result<()> {
    let manifest = &update.signed_manifest;
    output.write_all(&u32::try_from(manifest.len())?.to_be_bytes())?;
    output.write_all(manifest)?;
    io::copy(
        &mut (&mut input).take(update.artifact.size + 1),
        &mut output,
    )?;
    Ok(())
}

/// Start after confirmation. The graphical authentication agent can cancel
/// without the package stream being interpreted as terminal input.
pub fn install(update: &Update, installer: &Path) -> Result<()> {
    ensure!(
        update.signed_by_builder() && update.available && supported(&update.artifact.file),
        "Save the verified installer and use your system package manager."
    );
    let package = File::open(installer)?;
    ensure!(
        package.metadata()?.is_file(),
        "Expected a regular installer."
    );
    let mut helper = Command::new(PKEXEC)
        .args(["--disable-internal-agent", HELPER, "install-system-package"])
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let result = send(
        package,
        helper.stdin.take().context("No update pipe")?,
        update,
    );
    let status = helper.wait()?;
    ensure!(
        status.success(),
        "The system package installation failed or was cancelled. Ruca stayed open."
    );
    result
}

struct Pinned {
    _folder: TempDir,
    package: PathBuf,
    tool: &'static str,
    action: &'static str,
}

fn pin(mut input: impl Read, publisher: (&str, &str), parent: &Path) -> Result<Pinned> {
    let mut prefix = [0u8; 4];
    input.read_exact(&mut prefix)?;
    let size = u32::from_be_bytes(prefix);
    ensure!(
        (1..=MAX_MANIFEST).contains(&u64::from(size)),
        "Invalid release size"
    );
    let mut manifest = vec![0; size as usize];
    input.read_exact(&mut manifest)?;
    let update = Update::from_manifest(
        Source::parse(publisher.0)?,
        publisher.1,
        false,
        &target(),
        manifest,
    )?;
    ensure!(update.available, "Expected a newer release");
    let (tool, action) =
        manager(&update.artifact.file).context("Expected a Linux system package")?;
    let folder = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .prefix(".ruca-install-")
        .tempdir_in(parent)?;
    let package = folder.path().join(&update.artifact.file);
    // store checks the signed size and digest as it copies, and publishes the
    // result only inside this process's private directory.
    update.store(input, &package, &Download::default())?;
    Ok(Pinned {
        _folder: folder,
        package,
        tool,
        action,
    })
}

/// Entry point of the installed helper. No caller-selected feed, key, path,
/// package command or shell is used here.
pub fn install_from_stdin() -> Result<()> {
    let publisher = BUILT_IN.context("No publisher was built into this updater")?;
    ensure!(
        fs::metadata("/proc/self")?.uid() == 0
            && std::env::current_exe()? == Path::new(HELPER)
            && installed(HELPER)
            && system_path(Path::new(STAGING)),
        "Expected the installed system updater"
    );
    let pinned = pin(io::stdin().lock(), publisher, Path::new(STAGING))?;
    ensure!(installed(pinned.tool), "System package manager unavailable");
    let status = Command::new(pinned.tool)
        .arg(pinned.action)
        .arg(&pinned.package)
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("HOME", "/root")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .status()?;
    ensure!(status.success(), "System package installation failed");
    Ok(())
}

#[cfg(test)]
mod tests;
