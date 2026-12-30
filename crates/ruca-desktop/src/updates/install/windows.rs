//! The packaged per-user installer waits for this window to exit before
//! writing the desktop binary. MSI installations use the system installer
//! with an independently checked product and component registration.
use super::*;

pub(super) fn install(ready: Ready, installer: &Path) -> io::Result<Next> {
    if ready.update.artifact().file.ends_with(".msi") {
        ruca_update::msi::handoff(&ready.update, installer, &ready.program)
            .map_err(io::Error::other)?;
        return Ok(Next::InstallerRestarts);
    }
    if !ruca_update::msi::nsis_installation(&ready.program) {
        return Err(changed());
    }
    let parent = std::process::id();
    Command::new(installer)
        .arg(format!("/RucaUpdate={parent}"))
        .current_dir(ready.directory.path())
        .spawn()?;
    // The installer must remain readable after Ruca releases its files.
    let _ = ready.directory.keep();
    Ok(Next::InstallerRestarts)
}
