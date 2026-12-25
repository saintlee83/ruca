//! An owner-approved branch move also needs to protect sessions launched below the checkout root.
use super::*;

/// Read the launch path and stored state only. An interrupted worker still recorded as running
/// is a blocker until the owner resolves it. No process enumeration or transcript access.
pub fn checkout_busy(profile: &Path, checkout: &Path) -> io::Result<bool> {
    if !profile.join("sessions").try_exists()? {
        return Ok(false);
    }
    #[cfg(unix)]
    let profile = &private::existing_profile(profile)?;
    let root = profile.join("sessions");
    private::existing_directory(&root)?;
    for (i, entry) in root.read_dir()?.enumerate() {
        if i >= 4096 {
            return Err(invalid("Too many sessions to verify checkout activity"));
        }
        let entry = entry?;
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|v| Uuid::parse_str(v).ok())
        else {
            continue;
        };
        let dir = entry.path();
        let cwd = match active_folder(&dir) {
            Ok(None) => continue,
            Ok(Some(cwd)) => cwd,
            // An ended session that can never be read again must not hold every checkout.
            Err(e) => {
                let info = Info::unreadable(id, &dir, &e);
                if let Some(why) = info.unplaced_reason() {
                    return Err(io::Error::other(why));
                }
                info.cwd
            }
        };
        if cwd.starts_with(checkout) {
            return Ok(true);
        }
    }
    // The setup script of an automation has no session.
    Ok(root.join("chats.sqlite3").try_exists()?
        && Store::at(profile)?.chats()?.sets_up_in(checkout)?)
}

/// The folder of a session that has not ended.
fn active_folder(dir: &Path) -> io::Result<Option<PathBuf>> {
    private::existing_directory(dir)?;
    let active: Option<Vec<u8>> = read_only(&dir.join("session.sqlite3"))?
        .query_row(
            "SELECT cwd FROM session WHERE state IN ('starting','running','lost')",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    active
        .map(|bytes| Ok(PathBuf::from(serde_json::from_slice::<OsString>(&bytes)?)))
        .transpose()
}
